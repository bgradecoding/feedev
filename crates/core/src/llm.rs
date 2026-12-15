//! LLM 연결: 공급자 프리셋, 주소 다듬기, 요청 만들기, 응답 읽기.
//!
//! 여기서는 네트워크를 쓰지 않는다. 보낼 요청을 만들어 주고 받은 답을 읽어 줄 뿐이고, 보내는 일은 부르는 쪽이 한다
//! (데스크톱 앱은 이 컴퓨터에서, 서버는 서버에서). 그래서 같은 규칙을 양쪽이 쓰고, 네트워크 없이 시험한다.
//!
//! 말을 주고받는 방식은 세 가지다.
//! - `Anthropic`: Claude의 Messages API. Claude는 이 방식으로만 부른다(다른 방식의 호환 주소를 거치지 않는다).
//! - `Openai`: OpenAI의 chat completions. OpenAI, OpenRouter, Gemini의 호환 주소, LM Studio, llama.cpp, vLLM, LiteLLM 등이 이 방식이다.
//! - `Ollama`: Ollama의 자체 API.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Claude API의 버전. 요청 머리말 `anthropic-version` 에 싣는다
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// 안전 분류기가 요청을 거절했을 때 서버가 다른 모델로 이어 가게 하는 기능의 베타 이름
const ANTHROPIC_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// 연결 확인에 보내는 짧은 질문
pub const TEST_PROMPT: &str = "연결 확인입니다. OK 라는 한 단어로만 답하십시오.";
/// 연결 확인의 답 길이 한도. 생각을 먼저 하는 모델이 답까지 쓸 수 있게 넉넉히 둔다
pub const TEST_MAX_TOKENS: u32 = 2048;
/// 실제 일을 시킬 때의 답 길이 한도(한 번에 받는 요청)
pub const DEFAULT_MAX_TOKENS: u32 = 16000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Wire {
    Anthropic,
    Openai,
    Ollama,
}

/// 공급자 프리셋. 사용자는 이 가운데 하나를 골라 연결을 만든다
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub wire: Wire,
    /// 기본 주소. 비어 있으면 사용자가 적는다
    pub base_url: &'static str,
    /// API 키가 있어야 쓸 수 있는지
    pub needs_key: bool,
    /// 이 컴퓨터나 안쪽 망에서 도는 모델(자료가 밖으로 나가지 않는다)
    pub local: bool,
    /// 처음에 넣어 두는 모델 이름. 비어 있으면 목록에서 고른다
    pub default_model: &'static str,
    /// 답 길이 한도를 싣는 칸의 이름(`Openai` 방식에서만 쓴다)
    pub max_tokens_field: &'static str,
    /// 키를 따로 넣지 않았을 때 찾아보는 환경 변수 이름
    pub key_env: &'static [&'static str],
    /// 새 연결에 넣어 두는 '한 번에 읽는 양'(토큰). Ollama는 기본값이 작아서 긴 글이 소리 없이 잘린다. 0이면 쓰지 않는다
    pub default_context: u32,
    pub note: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "anthropic",
        label: "Anthropic (Claude)",
        wire: Wire::Anthropic,
        base_url: "https://api.anthropic.com",
        needs_key: true,
        local: false,
        default_model: "claude-opus-5-5",
        max_tokens_field: "max_tokens",
        key_env: &["ANTHROPIC_API_KEY"],
        default_context: 0,
        note: "Claude API 키(console.anthropic.com). 모델 이름은 [모델 불러오기]로 고릅니다.",
    },
    Preset {
        id: "openai",
        label: "OpenAI",
        wire: Wire::Openai,
        base_url: "https://api.openai.com/v1",
        needs_key: true,
        local: false,
        default_model: "",
        max_tokens_field: "max_completion_tokens",
        key_env: &["OPENAI_API_KEY"],
        default_context: 0,
        note: "OpenAI API 키(platform.openai.com). 모델 이름은 [모델 불러오기]로 고릅니다.",
    },
    Preset {
        id: "gemini",
        label: "Google Gemini",
        wire: Wire::Openai,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        needs_key: true,
        local: false,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &["GEMINI_API_KEY", "GOOGLE_GENERATIVE_AI_API_KEY"],
        default_context: 0,
        note: "Gemini API 키(aistudio.google.com). Gemini의 OpenAI 호환 주소로 붙습니다.",
    },
    Preset {
        id: "openrouter",
        label: "OpenRouter",
        wire: Wire::Openai,
        base_url: "https://openrouter.ai/api/v1",
        needs_key: true,
        local: false,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &["OPENROUTER_API_KEY"],
        default_context: 0,
        note: "OpenRouter API 키(openrouter.ai). 여러 회사의 모델을 한 키로 씁니다.",
    },
    Preset {
        id: "ollama",
        label: "Ollama (로컬)",
        wire: Wire::Ollama,
        base_url: "http://localhost:11434",
        needs_key: false,
        local: true,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &["OLLAMA_API_KEY"],
        default_context: 32768,
        note: "이 컴퓨터나 안쪽 망의 Ollama. 키는 필요 없습니다. 받아 둔 모델은 [모델 불러오기]로 고릅니다.",
    },
    Preset {
        id: "lmstudio",
        label: "LM Studio (로컬)",
        wire: Wire::Openai,
        base_url: "http://localhost:1234/v1",
        needs_key: false,
        local: true,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &["LMSTUDIO_API_KEY"],
        default_context: 0,
        note: "LM Studio의 로컬 서버(Developer 탭에서 서버를 켭니다). 키는 필요 없습니다.",
    },
    Preset {
        id: "litellm",
        label: "LiteLLM (로컬 게이트웨이)",
        wire: Wire::Openai,
        base_url: "http://localhost:4000/v1",
        needs_key: false,
        local: true,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &["LITELLM_API_KEY"],
        default_context: 0,
        note: "LiteLLM 프록시. 여러 공급자와 로컬 모델을 한 주소로 묶어 둔 곳에 붙습니다.",
    },
    Preset {
        id: "openai-compatible",
        label: "OpenAI 호환 서버",
        wire: Wire::Openai,
        base_url: "",
        needs_key: false,
        local: true,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &[],
        default_context: 0,
        note: "llama.cpp, vLLM, LocalAI, LiteLLM, 사내 게이트웨이처럼 OpenAI 방식으로 답하는 서버. 주소는 보통 /v1 로 끝납니다.",
    },
    Preset {
        id: "anthropic-compatible",
        label: "Anthropic 호환 서버",
        wire: Wire::Anthropic,
        base_url: "",
        needs_key: false,
        local: true,
        default_model: "",
        max_tokens_field: "max_tokens",
        key_env: &[],
        default_context: 0,
        note: "Claude의 Messages API 방식으로 답하는 서버(사내 게이트웨이, LiteLLM 등). Claude Code를 이 서버로 돌릴 때 씁니다.",
    },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// 사용자가 만들어 둔 연결. API 키는 여기 없다(따로 안전한 곳에 둔다)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
    pub preset: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    /// 모델이 한 번에 읽는 양(토큰). Ollama에서만 쓴다. 0이면 모델의 기본값
    #[serde(default)]
    pub context_window: u32,
    /// 답을 기다리는 시간(초). 0이면 기본값. 큰 로컬 모델은 처음 올릴 때 오래 걸린다
    #[serde(default)]
    pub timeout_secs: u32,
}

impl Connection {
    pub fn preset(&self) -> Option<&'static Preset> {
        preset(&self.preset)
    }
    pub fn wire(&self) -> Wire {
        self.preset().map(|p| p.wire).unwrap_or(Wire::Openai)
    }
    pub fn is_local(&self) -> bool {
        host_of(&self.base_url).is_some_and(is_private_host)
    }
    /// 답을 기다릴 시간. 로컬 모델은 메모리에 올리는 시간이 있어 더 길게 잡는다
    pub fn timeout(&self) -> u64 {
        match self.timeout_secs {
            0 if self.is_local() => 300,
            0 => 120,
            secs => u64::from(secs),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    /// 사람이 읽는 이름. 없으면 비어 있다
    pub label: String,
    /// 한 번에 읽는 양(토큰). 공급자가 알려 줄 때만
    pub context: Option<u64>,
}

/// 모델 성능·속도 등급(모델 선택기 배지 표시용)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelTier {
    /// 빠른 응답·경량 작업 (Flash / Haiku / Mini)
    Fast,
    /// 속도·품질 균형 기본형 (Sonnet / Pro / Standard)
    Balanced,
    /// 심층 추론·대규모 설계 (Opus / o3 / Max)
    Deep,
}

impl ModelTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "빠름",
            Self::Balanced => "균형",
            Self::Deep => "심층",
        }
    }
}

/// 추론(생각하기) 강도 설정 — Zed / Antigravity 스타일 모델 선택기에서 세션별·기본값으로 고른다
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReasoningEffort {
    #[default]
    Default,
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    pub const ALL: &[Self] = &[Self::Default, Self::Low, Self::Medium, Self::High];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "기본",
            Self::Low => "낮음",
            Self::Medium => "보통",
            Self::High => "높음",
        }
    }

    pub fn wire_value(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }
}

/// 모델 불러오기 전에도 바로 고를 수 있는 공급자별 추천 카탈로그
#[derive(Debug, Clone, Copy)]
pub struct KnownModel {
    pub preset: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    pub tier: ModelTier,
    pub context: u64,
    pub reasoning: bool,
    pub summary: &'static str,
}

pub const KNOWN_MODELS: &[KnownModel] = &[
    // Anthropic
    KnownModel { preset: "anthropic", id: "claude-opus-5-5", label: "Claude Opus 5.5", tier: ModelTier::Deep, context: 1_000_000, reasoning: true, summary: "대규모 아키텍처·정밀 교차 리뷰" },
    KnownModel { preset: "anthropic", id: "claude-sonnet-5-5", label: "Claude Sonnet 5.5", tier: ModelTier::Balanced, context: 1_000_000, reasoning: true, summary: "설계·코드 구현 표준 모델" },
    KnownModel { preset: "anthropic", id: "claude-haiku-5-5", label: "Claude Haiku 5.5", tier: ModelTier::Fast, context: 200_000, reasoning: false, summary: "빠른 정합성 수정·경량 질의" },
    // OpenAI
    KnownModel { preset: "openai", id: "gpt-5.4", label: "GPT-5.4", tier: ModelTier::Balanced, context: 400_000, reasoning: true, summary: "범용 설계·풀스택 코딩 균형" },
    KnownModel { preset: "openai", id: "o3", label: "OpenAI o3", tier: ModelTier::Deep, context: 200_000, reasoning: true, summary: "복합 요구사항·계약 불일치 심층 추론" },
    KnownModel { preset: "openai", id: "o4-mini", label: "OpenAI o4-mini", tier: ModelTier::Fast, context: 200_000, reasoning: true, summary: "빠른 추론·단위 검증" },
    // Google Gemini
    KnownModel { preset: "gemini", id: "gemini-3.1-pro-preview", label: "Gemini 3.1 Pro", tier: ModelTier::Deep, context: 1_000_000, reasoning: true, summary: "1M 컨텍스트 전체 저장소 분석·리뷰" },
    KnownModel { preset: "gemini", id: "gemini-2.5-pro", label: "Gemini 2.5 Pro", tier: ModelTier::Balanced, context: 1_000_000, reasoning: true, summary: "대용량 문서·설계 정합성 검토" },
    KnownModel { preset: "gemini", id: "gemini-2.5-flash", label: "Gemini 2.5 Flash", tier: ModelTier::Fast, context: 1_000_000, reasoning: true, summary: "초고속 응답·반복 점검" },
    // OpenRouter
    KnownModel { preset: "openrouter", id: "anthropic/claude-sonnet-5-5", label: "Claude Sonnet 5.5 (OR)", tier: ModelTier::Balanced, context: 1_000_000, reasoning: true, summary: "OpenRouter 경유 Claude 표준" },
    KnownModel { preset: "openrouter", id: "openai/o3", label: "OpenAI o3 (OR)", tier: ModelTier::Deep, context: 200_000, reasoning: true, summary: "OpenRouter 경유 심층 추론" },
    KnownModel { preset: "openrouter", id: "google/gemini-2.5-pro", label: "Gemini 2.5 Pro (OR)", tier: ModelTier::Balanced, context: 1_000_000, reasoning: true, summary: "OpenRouter 경유 대용량 컨텍스트" },
    KnownModel { preset: "openrouter", id: "deepseek/deepseek-r1", label: "DeepSeek R1 (OR)", tier: ModelTier::Deep, context: 128_000, reasoning: true, summary: "교차 계열 독립 검증용 추론 모델" },
    // Ollama (Local)
    KnownModel { preset: "ollama", id: "qwen3-coder:30b", label: "Qwen3 Coder 30B", tier: ModelTier::Deep, context: 128_000, reasoning: true, summary: "로컬 고성능 코드·설계 에이전트" },
    KnownModel { preset: "ollama", id: "qwen2.5-coder:14b", label: "Qwen2.5 Coder 14B", tier: ModelTier::Balanced, context: 65_536, reasoning: false, summary: "중급 메모리 Mac 권장 로컬 모델" },
    KnownModel { preset: "ollama", id: "deepseek-r1:14b", label: "DeepSeek R1 14B", tier: ModelTier::Balanced, context: 65_536, reasoning: true, summary: "외부 유출 없는 로컬 독립 리뷰" },
    KnownModel { preset: "ollama", id: "llama3.2:latest", label: "Llama 3.2", tier: ModelTier::Fast, context: 128_000, reasoning: false, summary: "가벼운 로컬 연결 확인·요약" },
    // LM Studio (Local)
    KnownModel { preset: "lmstudio", id: "qwen2.5-coder-14b-instruct", label: "Qwen2.5 Coder 14B", tier: ModelTier::Balanced, context: 65_536, reasoning: false, summary: "LM Studio 로컬 코딩 표준" },
    KnownModel { preset: "lmstudio", id: "deepseek-r1-distill-qwen-14b", label: "DeepSeek R1 Distill 14B", tier: ModelTier::Balanced, context: 65_536, reasoning: true, summary: "LM Studio 로컬 추론·독립 리뷰" },
];

pub fn known_models_for(preset_id: &str) -> Vec<&'static KnownModel> {
    KNOWN_MODELS.iter().filter(|m| m.preset == preset_id).collect()
}

pub fn known_model(model_id: &str) -> Option<&'static KnownModel> {
    let norm = model_id.trim();
    KNOWN_MODELS.iter().find(|m| m.id.eq_ignore_ascii_case(norm))
}

/// 토큰 한도를 `200K`, `1M` 처럼 짧고 읽기 쉬운 배지 글자로 바꾼다
pub fn format_context(tokens: u64) -> String {
    if tokens == 0 {
        String::new()
    } else if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{}K", tokens / 1_000)
    } else {
        format!("{tokens}")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatReply {
    pub text: String,
    /// 실제로 답한 모델(공급자가 알려 준 이름)
    pub model: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// 답이 길이 한도에 걸려 끊겼는지
    pub truncated: bool,
}

// ---- 주소 -----------------------------------------------------------------

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next();
    }
    Some(authority.rsplit_once(':').map_or(authority, |(host, port)| if port.bytes().all(|b| b.is_ascii_digit()) { host } else { authority }))
}

/// 이 컴퓨터나 안쪽 망의 주소인지. 이런 주소에는 암호화하지 않은 http 로도 붙는다.
pub fn is_private_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host == "::1" || host == "host.docker.internal" || host.ends_with(".local") || host.ends_with(".localhost") || host.ends_with(".internal") || host.ends_with(".lan") {
        return true;
    }
    let octets: Vec<u8> = host.split('.').filter_map(|part| part.parse().ok()).collect();
    if octets.len() == 4 && host.split('.').count() == 4 {
        // 10/8, 172.16/12, 192.168/16, 127/8. 169.254(자동 설정 주소)는 뺀다
        return matches!(octets[..], [10, ..] | [127, ..] | [192, 168, ..]) || (octets[0] == 172 && (16..=31).contains(&octets[1]));
    }
    // 점이 없는 이름은 안쪽 망의 컴퓨터 이름이다(예: gpu-box)
    !host.is_empty() && !host.contains('.') && !host.contains(':')
}

/// 사용자가 적은 주소를 그 방식이 쓰는 꼴로 다듬는다.
/// 밖으로 나가는 주소는 https 만 받는다(키와 자료가 그대로 지나가지 않게). http 는 이 컴퓨터와 안쪽 망일 때만 받는다.
pub fn clean_base_url(wire: Wire, input: &str) -> Result<String, String> {
    let url = input.trim().trim_end_matches('/');
    let Some((scheme, rest)) = url.split_once("://") else { return Err("주소는 http:// 또는 https:// 로 시작해야 합니다".into()) };
    if rest.is_empty() || rest.contains(['?', '#', '@', ' ']) || rest.chars().any(char::is_control) {
        return Err("주소에는 호스트, 포트, 경로만 적습니다. 예: http://localhost:11434".into());
    }
    let host = host_of(url).unwrap_or("");
    match scheme.to_ascii_lowercase().as_str() {
        "https" => {}
        "http" if is_private_host(host) => {}
        "http" => return Err("이 컴퓨터나 안쪽 망이 아닌 주소에는 https 로만 붙습니다".into()),
        _ => return Err("주소는 http:// 또는 https:// 로 시작해야 합니다".into()),
    }
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let path = path.trim_matches('/');
    let path = match wire {
        // 뒤에 /v1/messages 를 붙이므로 사용자가 적은 /v1 은 뗀다
        Wire::Anthropic => path.strip_suffix("v1").map_or(path, |p| p.trim_end_matches('/')),
        // 경로를 적지 않았으면 /v1 을 붙인다(이 방식의 서버는 거의 모두 /v1 아래에 있다)
        Wire::Openai if path.is_empty() => "v1",
        Wire::Openai => path.strip_suffix("/chat/completions").or_else(|| path.strip_suffix("/models")).unwrap_or(path),
        // Ollama의 자체 API는 맨 위에 있다. OpenAI 호환 주소(/v1)나 /api 를 적었으면 뗀다
        Wire::Ollama => path.strip_suffix("v1").or_else(|| path.strip_suffix("api")).map_or(path, |p| p.trim_end_matches('/')),
    };
    let scheme = scheme.to_ascii_lowercase();
    Ok(if path.is_empty() { format!("{scheme}://{authority}") } else { format!("{scheme}://{authority}/{path}") })
}

// ---- 요청 만들기 -----------------------------------------------------------

fn auth_headers(wire: Wire, key: &str) -> Vec<(String, String)> {
    let mut headers = vec![("accept".to_string(), "application/json".to_string())];
    match wire {
        Wire::Anthropic => {
            headers.push(("anthropic-version".into(), ANTHROPIC_VERSION.into()));
            if !key.is_empty() {
                headers.push(("x-api-key".into(), key.into()));
            }
        }
        // 키 없이 도는 로컬 서버에는 인증 머리말을 보내지 않는다
        Wire::Openai | Wire::Ollama if !key.is_empty() => headers.push(("authorization".into(), format!("Bearer {key}"))),
        Wire::Openai | Wire::Ollama => {}
    }
    headers
}

/// 쓸 수 있는 모델을 묻는 요청
pub fn models_request(conn: &Connection, key: &str) -> HttpRequest {
    let wire = conn.wire();
    let url = match wire {
        Wire::Anthropic => format!("{}/v1/models?limit=1000", conn.base_url),
        Wire::Openai => format!("{}/models", conn.base_url),
        Wire::Ollama => format!("{}/api/tags", conn.base_url),
    };
    HttpRequest { method: "GET", url, headers: auth_headers(wire, key), body: None }
}

/// 거절했을 때 서버가 다른 모델로 이어 가는 기능을 받는 Claude 모델인지
fn takes_refusal_fallback(model: &str) -> bool {
    ["claude-fable-5", "claude-mythos-5", "claude-opus-5", "claude-sonnet-5-5"].iter().any(|family| model.starts_with(family))
}

/// 질문 하나를 보내고 답 하나를 받는 요청(흘려 받지 않는다).
pub fn chat_request(conn: &Connection, key: &str, system: Option<&str>, user: &str, max_tokens: u32) -> HttpRequest {
    let wire = conn.wire();
    let mut headers = auth_headers(wire, key);
    headers.push(("content-type".into(), "application/json".into()));
    let (url, body) = match wire {
        Wire::Anthropic => {
            // 생각하기와 표본 뽑기 설정은 싣지 않는다. 모델마다 받는 값이 달라서, 싣지 않는 것이 어느 모델에서나 통한다
            let mut body = json!({ "model": conn.model, "max_tokens": max_tokens, "messages": [{ "role": "user", "content": user }] });
            if let Some(system) = system {
                body["system"] = json!(system);
            }
            // Anthropic에 바로 붙을 때만: 안전 분류기가 거절하면 서버가 다른 모델로 이어서 답한다.
            // 호환 서버(게이트웨이)는 이 칸을 모를 수 있어 싣지 않는다
            if conn.preset == "anthropic" && takes_refusal_fallback(&conn.model) {
                body["fallbacks"] = json!("default");
                headers.push(("anthropic-beta".into(), ANTHROPIC_FALLBACK_BETA.into()));
            }
            (format!("{}/v1/messages", conn.base_url), body)
        }
        Wire::Openai => {
            let mut messages = Vec::new();
            if let Some(system) = system {
                messages.push(json!({ "role": "system", "content": system }));
            }
            messages.push(json!({ "role": "user", "content": user }));
            let mut body = json!({ "model": conn.model, "messages": messages, "stream": false });
            body[conn.preset().map_or("max_tokens", |p| p.max_tokens_field)] = json!(max_tokens);
            (format!("{}/chat/completions", conn.base_url), body)
        }
        Wire::Ollama => {
            let mut messages = Vec::new();
            if let Some(system) = system {
                messages.push(json!({ "role": "system", "content": system }));
            }
            messages.push(json!({ "role": "user", "content": user }));
            let mut options = json!({ "num_predict": max_tokens });
            if conn.context_window > 0 {
                options["num_ctx"] = json!(conn.context_window);
            }
            (format!("{}/api/chat", conn.base_url), json!({ "model": conn.model, "messages": messages, "stream": false, "options": options }))
        }
    };
    HttpRequest { method: "POST", url, headers, body: Some(body) }
}

// ---- 응답 읽기 -------------------------------------------------------------

fn text<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    path.iter().try_fold(v, |v, key| v.get(key)).and_then(Value::as_str).unwrap_or("")
}

pub fn parse_models(wire: Wire, body: &Value) -> Vec<ModelInfo> {
    // Ollama는 이름이 `name` 에, 나머지는 `id` 에 있다
    let id_keys: [&str; 3] = if wire == Wire::Ollama { ["name", "model", "id"] } else { ["id", "name", "model"] };
    // 목록은 `data` 나 `models` 아래에 있거나, 서버에 따라 맨 위에 바로 온다
    let items = body.get("data").and_then(Value::as_array).or_else(|| body.get("models").and_then(Value::as_array)).or_else(|| body.as_array()).map(Vec::as_slice).unwrap_or(&[]);
    let mut out: Vec<ModelInfo> = items
        .iter()
        .filter_map(|m| {
            let id = id_keys.iter().find_map(|k| m.get(*k).and_then(Value::as_str))?.to_string();
            let label = [text(m, &["display_name"]), text(m, &["name"])].into_iter().find(|l| !l.is_empty() && *l != id).unwrap_or("").to_string();
            let context = ["max_input_tokens", "context_length", "context_window", "max_context_length"].iter().find_map(|k| m.get(*k).and_then(Value::as_u64));
            Some(ModelInfo { id, label, context })
        })
        .collect();
    out.dedup_by(|a, b| a.id == b.id);
    out
}

fn joined_text(parts: &Value) -> String {
    match parts {
        Value::String(s) => s.clone(),
        // 내용이 조각의 목록으로 오는 경우: 글 조각만 잇는다
        Value::Array(items) => items.iter().filter(|p| p.get("type").and_then(Value::as_str).is_none_or(|t| t == "text" || t == "output_text")).map(|p| text(p, &["text"])).collect::<Vec<_>>().join(""),
        _ => String::new(),
    }
}

pub fn parse_chat(wire: Wire, body: &Value) -> Result<ChatReply, String> {
    match wire {
        Wire::Anthropic => {
            // 내용을 읽기 전에 왜 멈췄는지부터 본다. 거절이면 내용이 비어 있다
            let stop = text(body, &["stop_reason"]);
            if stop == "refusal" {
                let category = text(body, &["stop_details", "category"]);
                return Err(if category.is_empty() { "모델이 이 요청을 거절했습니다".into() } else { format!("모델이 이 요청을 거절했습니다(분류: {category})") });
            }
            let content = body.get("content").and_then(Value::as_array).ok_or("답의 모양이 Claude의 Messages API와 다릅니다. 주소가 이 방식의 서버인지 확인하십시오")?;
            let text_out = content.iter().filter(|b| text(b, &["type"]) == "text").map(|b| text(b, &["text"])).collect::<Vec<_>>().join("");
            Ok(ChatReply { text: text_out, model: text(body, &["model"]).into(), input_tokens: body["usage"]["input_tokens"].as_u64(), output_tokens: body["usage"]["output_tokens"].as_u64(), truncated: stop == "max_tokens" })
        }
        Wire::Openai => {
            let choice = body.get("choices").and_then(|c| c.get(0)).ok_or("답의 모양이 OpenAI의 chat completions와 다릅니다. 주소가 /v1 로 끝나는지 확인하십시오")?;
            Ok(ChatReply {
                text: joined_text(&choice["message"]["content"]),
                model: text(body, &["model"]).into(),
                input_tokens: body["usage"]["prompt_tokens"].as_u64(),
                output_tokens: body["usage"]["completion_tokens"].as_u64(),
                truncated: text(choice, &["finish_reason"]) == "length",
            })
        }
        Wire::Ollama => {
            let message = body.get("message").ok_or("답의 모양이 Ollama의 것과 다릅니다. 주소가 Ollama 서버인지 확인하십시오")?;
            Ok(ChatReply { text: joined_text(&message["content"]), model: text(body, &["model"]).into(), input_tokens: body["prompt_eval_count"].as_u64(), output_tokens: body["eval_count"].as_u64(), truncated: text(body, &["done_reason"]) == "length" })
        }
    }
}

/// 공급자가 오류로 답했을 때 사람에게 보일 말. 공급자가 준 까닭을 한 줄로 줄여 붙인다(키는 답에 들어 있지 않다).
pub fn describe_error(status: u16, body: &Value) -> String {
    // 오류를 목록에 싸서 주는 공급자도 있다(Gemini의 호환 주소)
    let body = body.as_array().and_then(|items| items.first()).unwrap_or(body);
    let reason = [text(body, &["error", "message"]), text(body, &["error"]), text(body, &["message"]), text(body, &["detail"])].into_iter().find(|m| !m.is_empty()).unwrap_or("");
    let reason: String = reason.chars().map(|c| if c.is_control() { ' ' } else { c }).take(240).collect();
    let tail = if reason.is_empty() { String::new() } else { format!(" ({})", reason.trim()) };
    match status {
        401 | 403 => format!("API 키가 맞지 않거나 이 일을 할 권한이 없습니다{tail}"),
        404 => format!("주소나 모델을 찾지 못했습니다. 주소와 모델 이름을 확인하십시오{tail}"),
        400 | 422 => format!("공급자가 요청을 받지 않았습니다{tail}"),
        408 | 504 => format!("공급자가 시간 안에 답하지 않았습니다{tail}"),
        429 => format!("요청이 너무 많거나 한도를 넘었습니다{tail}"),
        500..=599 => format!("공급자 쪽에서 오류가 났습니다({status}){tail}"),
        _ => format!("공급자가 뜻밖의 답을 했습니다({status}){tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(preset: &str, base: &str, model: &str) -> Connection {
        Connection { id: "c1".into(), preset: preset.into(), label: "시험".into(), base_url: base.into(), model: model.into(), context_window: 0, timeout_secs: 0 }
    }
    fn header<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
        req.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn every_preset_has_a_usable_default_address() {
        for p in PRESETS {
            if !p.base_url.is_empty() {
                assert_eq!(clean_base_url(p.wire, p.base_url).as_deref(), Ok(p.base_url), "{}", p.id);
            }
            assert!(preset(p.id).is_some());
        }
        assert_eq!(preset("anthropic").unwrap().default_model, "claude-opus-5-5");
        assert_eq!(preset("ollama").unwrap().default_context, 32768);
    }

    #[test]
    fn addresses_are_shaped_for_each_wire() {
        // Claude: /v1 은 우리가 붙인다
        assert_eq!(clean_base_url(Wire::Anthropic, " https://api.anthropic.com/v1/ ").unwrap(), "https://api.anthropic.com");
        assert_eq!(clean_base_url(Wire::Anthropic, "https://gw.corp.example/anthropic").unwrap(), "https://gw.corp.example/anthropic");
        // OpenAI 방식: 경로가 없으면 /v1
        assert_eq!(clean_base_url(Wire::Openai, "http://localhost:1234").unwrap(), "http://localhost:1234/v1");
        assert_eq!(clean_base_url(Wire::Openai, "http://localhost:8080/v1/chat/completions").unwrap(), "http://localhost:8080/v1");
        assert_eq!(clean_base_url(Wire::Openai, "https://openrouter.ai/api/v1").unwrap(), "https://openrouter.ai/api/v1");
        // Ollama: 자체 API는 맨 위
        assert_eq!(clean_base_url(Wire::Ollama, "http://localhost:11434/v1").unwrap(), "http://localhost:11434");
        assert_eq!(clean_base_url(Wire::Ollama, "http://192.168.0.20:11434/api/").unwrap(), "http://192.168.0.20:11434");
        assert_eq!(clean_base_url(Wire::Ollama, "HTTP://gpu-box:11434").unwrap(), "http://gpu-box:11434");
    }

    #[test]
    fn plain_http_only_inside() {
        for ok in ["http://localhost:11434", "http://127.0.0.1:1234", "http://10.0.0.5:8000", "http://172.20.1.1:8000", "http://192.168.1.9:11434", "http://gpu-box:11434", "http://llm.internal", "http://mac.local:1234", "http://[::1]:11434"] {
            assert!(clean_base_url(Wire::Openai, ok).is_ok(), "{ok}");
        }
        for bad in ["http://api.openai.com/v1", "http://8.8.8.8:11434", "http://172.32.0.1", "http://169.254.169.254", "http://localhost.evil.example", "ftp://localhost", "localhost:11434", "https://user:pw@host/v1", "https://host/v1?key=1", "https://"] {
            assert!(clean_base_url(Wire::Openai, bad).is_err(), "{bad}");
        }
        assert!(conn("ollama", "http://localhost:11434", "m").is_local());
        assert!(!conn("openai", "https://api.openai.com/v1", "m").is_local());
        // 로컬 모델은 처음 올릴 때 오래 걸려 더 기다린다
        assert_eq!((conn("ollama", "http://localhost:11434", "m").timeout(), conn("openai", "https://api.openai.com/v1", "m").timeout()), (300, 120));
    }

    #[test]
    fn claude_is_called_through_the_messages_api() {
        let c = conn("anthropic", "https://api.anthropic.com", "claude-opus-5-5");
        let list = models_request(&c, "sk-ant-test");
        assert_eq!((list.method, list.url.as_str()), ("GET", "https://api.anthropic.com/v1/models?limit=1000"));
        assert_eq!((header(&list, "x-api-key"), header(&list, "anthropic-version")), (Some("sk-ant-test"), Some("2026-10-21")));

        let chat = chat_request(&c, "sk-ant-test", Some("짧게 답한다"), "안녕", 2048);
        assert_eq!(chat.url, "https://api.anthropic.com/v1/messages");
        let body = chat.body.as_ref().unwrap();
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["max_tokens"], 2048);
        assert_eq!(body["system"], "짧게 답한다");
        assert_eq!(body["messages"], json!([{ "role": "user", "content": "안녕" }]));
        // 모델마다 받는 값이 다른 설정은 싣지 않는다
        for absent in ["temperature", "top_p", "top_k", "thinking", "stream"] {
            assert!(body.get(absent).is_none(), "{absent}");
        }
        // 바로 붙을 때는 거절 대비를 켠다
        assert_eq!((body["fallbacks"].as_str(), header(&chat, "anthropic-beta")), (Some("default"), Some("server-side-fallback-2026-07-01")));
        // 이 기능이 없는 모델과 호환 서버에는 싣지 않는다
        let haiku = chat_request(&conn("anthropic", "https://api.anthropic.com", "claude-haiku-5-5"), "k", None, "x", 10);
        assert!(haiku.body.as_ref().unwrap().get("fallbacks").is_none() && header(&haiku, "anthropic-beta").is_none());
        let gateway = chat_request(&conn("anthropic-compatible", "https://gw.corp.example", "claude-opus-5-5"), "", None, "x", 10);
        assert!(gateway.body.as_ref().unwrap().get("fallbacks").is_none() && header(&gateway, "x-api-key").is_none());
        assert_eq!(gateway.url, "https://gw.corp.example/v1/messages");
    }

    #[test]
    fn claude_answers_are_read_after_checking_why_it_stopped() {
        let ok = json!({ "model": "claude-opus-5-5", "stop_reason": "end_turn", "content": [{ "type": "thinking", "thinking": "" }, { "type": "text", "text": "OK" }], "usage": { "input_tokens": 20, "output_tokens": 5 } });
        assert_eq!(parse_chat(Wire::Anthropic, &ok).unwrap(), ChatReply { text: "OK".into(), model: "claude-opus-5-5".into(), input_tokens: Some(20), output_tokens: Some(5), truncated: false });
        let cut = json!({ "model": "m", "stop_reason": "max_tokens", "content": [] });
        assert!(parse_chat(Wire::Anthropic, &cut).unwrap().truncated);
        let refused = json!({ "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": "cyber" }, "content": [] });
        assert_eq!(parse_chat(Wire::Anthropic, &refused).unwrap_err(), "모델이 이 요청을 거절했습니다(분류: cyber)");
        assert!(parse_chat(Wire::Anthropic, &json!({ "choices": [] })).is_err());
        let models = json!({ "data": [{ "id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "max_input_tokens": 1000000 }, { "id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5" }] });
        assert_eq!(parse_models(Wire::Anthropic, &models)[0], ModelInfo { id: "claude-opus-5-5".into(), label: "Claude Opus 5.5".into(), context: Some(1_000_000) });
    }

    #[test]
    fn openai_style_servers() {
        let local = conn("lmstudio", "http://localhost:1234/v1", "qwen2.5-coder");
        let list = models_request(&local, "");
        assert_eq!(list.url, "http://localhost:1234/v1/models");
        assert!(header(&list, "authorization").is_none(), "키 없는 로컬 서버에는 인증 머리말을 보내지 않는다");
        let chat = chat_request(&local, "", Some("s"), "u", 64);
        assert_eq!(chat.url, "http://localhost:1234/v1/chat/completions");
        let body = chat.body.unwrap();
        assert_eq!(body["messages"], json!([{ "role": "system", "content": "s" }, { "role": "user", "content": "u" }]));
        assert_eq!((body["max_tokens"].as_u64(), body["stream"].as_bool()), (Some(64), Some(false)));
        // OpenAI 본가는 한도 칸의 이름이 다르다
        let openai = chat_request(&conn("openai", "https://api.openai.com/v1", "m"), "sk-test", None, "u", 64);
        let body = openai.body.as_ref().unwrap();
        assert_eq!((body["max_completion_tokens"].as_u64(), body.get("max_tokens")), (Some(64), None));
        assert_eq!(header(&openai, "authorization"), Some("Bearer sk-test"));

        let reply = json!({ "model": "qwen2.5-coder", "choices": [{ "message": { "role": "assistant", "content": "OK" }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 9, "completion_tokens": 1 } });
        assert_eq!(parse_chat(Wire::Openai, &reply).unwrap(), ChatReply { text: "OK".into(), model: "qwen2.5-coder".into(), input_tokens: Some(9), output_tokens: Some(1), truncated: false });
        let parts = json!({ "choices": [{ "message": { "content": [{ "type": "text", "text": "O" }, { "type": "text", "text": "K" }] }, "finish_reason": "length" }] });
        let reply = parse_chat(Wire::Openai, &parts).unwrap();
        assert_eq!((reply.text.as_str(), reply.truncated), ("OK", true));
        // 목록을 맨 위에 바로 주는 서버
        assert_eq!(parse_models(Wire::Openai, &json!([{ "id": "x" }]))[0].id, "x");
        let models = json!({ "object": "list", "data": [{ "id": "a/b", "name": "A B", "context_length": 32768 }, { "id": "c" }] });
        assert_eq!(parse_models(Wire::Openai, &models), vec![ModelInfo { id: "a/b".into(), label: "A B".into(), context: Some(32768) }, ModelInfo { id: "c".into(), label: String::new(), context: None }]);
    }

    #[test]
    fn ollama_native_api() {
        let mut c = conn("ollama", "http://localhost:11434", "llama3.2");
        assert_eq!(models_request(&c, "").url, "http://localhost:11434/api/tags");
        let body = chat_request(&c, "", None, "u", 64).body.unwrap();
        assert_eq!(body["options"], json!({ "num_predict": 64 }));
        assert_eq!(body["stream"], false);
        c.context_window = 32768;
        assert_eq!(chat_request(&c, "", None, "u", 64).body.unwrap()["options"]["num_ctx"], 32768);
        let tags = json!({ "models": [{ "name": "llama3.2:latest", "model": "llama3.2:latest", "size": 2019393189u64, "details": { "parameter_size": "3.2B" } }] });
        assert_eq!(parse_models(Wire::Ollama, &tags), vec![ModelInfo { id: "llama3.2:latest".into(), label: String::new(), context: None }]);
        let reply = json!({ "model": "llama3.2", "message": { "role": "assistant", "content": "OK" }, "done": true, "done_reason": "stop", "prompt_eval_count": 30, "eval_count": 2 });
        assert_eq!(parse_chat(Wire::Ollama, &reply).unwrap(), ChatReply { text: "OK".into(), model: "llama3.2".into(), input_tokens: Some(30), output_tokens: Some(2), truncated: false });
    }

    #[test]
    fn errors_say_what_to_check() {
        let anthropic = json!({ "type": "error", "error": { "type": "authentication_error", "message": "invalid x-api-key" } });
        assert_eq!(describe_error(401, &anthropic), "API 키가 맞지 않거나 이 일을 할 권한이 없습니다 (invalid x-api-key)");
        assert_eq!(describe_error(404, &json!({ "error": "model 'x' not found" })), "주소나 모델을 찾지 못했습니다. 주소와 모델 이름을 확인하십시오 (model 'x' not found)");
        assert!(describe_error(429, &Value::Null).starts_with("요청이 너무 많거나"));
        assert!(describe_error(503, &json!({ "message": "line1\nline2" })).ends_with("(line1 line2)"));
        // Gemini의 호환 주소는 오류를 목록에 싸서 준다(실제 응답에서 확인)
        let gemini = json!([{ "error": { "code": 400, "message": "Please pass a valid API key", "status": "INVALID_ARGUMENT" } }]);
        assert_eq!(describe_error(400, &gemini), "공급자가 요청을 받지 않았습니다 (Please pass a valid API key)");
    }

    #[test]
    fn curated_catalog_and_context_badges_are_consistent() {
        assert!(!known_models_for("anthropic").is_empty());
        assert!(!known_models_for("openai").is_empty());
        assert!(!known_models_for("gemini").is_empty());
        assert!(!known_models_for("ollama").is_empty());
        for km in KNOWN_MODELS {
            assert!(preset(km.preset).is_some(), "unknown preset {}", km.preset);
            assert!(!km.id.is_empty() && !km.label.is_empty() && km.context > 0);
        }
        assert_eq!(known_model("claude-opus-5-5").unwrap().tier, ModelTier::Deep);
        assert_eq!(format_context(1_000_000), "1M");
        assert_eq!(format_context(200_000), "200K");
        assert_eq!(format_context(65_536), "65K");
        assert_eq!(ReasoningEffort::High.wire_value(), Some("high"));
        assert_eq!(ReasoningEffort::Default.wire_value(), None);
    }
}
