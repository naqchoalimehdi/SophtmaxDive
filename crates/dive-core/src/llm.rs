use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedLlmSettings {
    pub base_url: String,
    pub model: String,
    pub max_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_dpapi_b64: Option<String>,
}

pub fn llm_settings_path() -> PathBuf {
    crate::data_dir().join("llm_settings.json")
}

#[cfg(windows)]
fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: plaintext.len() as u32,
            pbData: plaintext.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, None, None, None, None, 0, &mut output)
            .context("CryptProtectData failed")?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let encrypted = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(encrypted)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: ciphertext.len() as u32,
            pbData: ciphertext.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut output)
            .context("CryptUnprotectData failed")?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let decrypted = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(decrypted)
    }
}

#[cfg(not(windows))]
fn dpapi_protect(_plaintext: &[u8]) -> Result<Vec<u8>> {
    Err(anyhow!("DPAPI key encryption is only available on Windows"))
}

#[cfg(not(windows))]
fn dpapi_unprotect(_ciphertext: &[u8]) -> Result<Vec<u8>> {
    Err(anyhow!("DPAPI key decryption is only available on Windows"))
}

pub fn save_llm_settings_encrypted(
    api_key: &str,
    base_url: &str,
    model: &str,
    max_tokens: u32,
) -> Result<PathBuf> {
    let encrypted = if !api_key.trim().is_empty() {
        let blob = dpapi_protect(api_key.trim().as_bytes())?;
        Some(base64::engine::general_purpose::STANDARD.encode(blob))
    } else {
        load_saved_llm_settings()
            .ok()
            .flatten()
            .and_then(|s| s.api_key_dpapi_b64)
    };
    let settings = SavedLlmSettings {
        base_url: base_url.trim().trim_end_matches('/').to_string(),
        model: model.trim().to_string(),
        max_tokens,
        api_key_dpapi_b64: encrypted,
    };
    let path = llm_settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, serde_json::to_string_pretty(&settings)?)?;
    Ok(path)
}

pub fn load_saved_llm_settings() -> Result<Option<SavedLlmSettings>> {
    let path = llm_settings_path();
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)?;
    Ok(Some(serde_json::from_str(&raw)?))
}

pub fn clear_saved_llm_settings() -> Result<()> {
    let path = llm_settings_path();
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub max_tokens: u32,
}

impl LlmConfig {
    /// Reads configuration from environment variables (never writes keys to disk).
    pub fn from_env(model_override: Option<&str>) -> Result<Self> {
        let saved = load_saved_llm_settings().ok().flatten();
        let saved_key = saved
            .as_ref()
            .and_then(|s| s.api_key_dpapi_b64.as_deref())
            .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
            .and_then(|blob| dpapi_unprotect(&blob).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default();

        let api_key = std::env::var("SOPHTMAXDIVE_API_KEY")
            .or_else(|_| std::env::var("OPENAI_COMPATIBLE_API_KEY"))
            .or_else(|_| std::env::var("OPENROUTER_API_KEY"))
            .or_else(|_| std::env::var("OPENAI_API_KEY"))
            .or_else(|_| std::env::var("DASHSCOPE_API_KEY"))
            .unwrap_or(saved_key);

        let base_url = std::env::var("SOPHTMAXDIVE_BASE_URL")
            .or_else(|_| std::env::var("FREEFALL_OPENAI_COMPATIBLE_BASE_URL"))
            .ok()
            .or_else(|| saved.as_ref().map(|s| s.base_url.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| {
                if std::env::var("OPENROUTER_API_KEY").is_ok() {
                    "https://openrouter.ai/api/v1".to_string()
                } else if std::env::var("DASHSCOPE_API_KEY").is_ok() {
                    "https://dashscope-intl.aliyuncs.com/compatible-mode/v1".to_string()
                } else {
                    "https://api.openai.com/v1".to_string()
                }
            });

        let model = model_override
            .map(str::to_string)
            .or_else(|| std::env::var("SOPHTMAXDIVE_MODEL").ok())
            .or_else(|| saved.as_ref().map(|s| s.model.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "deepseek-v4.1-flash".to_string());

        let max_tokens = std::env::var("SOPHTMAXDIVE_MAX_TOKENS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .or_else(|| saved.as_ref().map(|s| s.max_tokens))
            .unwrap_or(2048);

        if api_key.trim().is_empty() && !base_url.contains("localhost") && !base_url.contains("127.0.0.1") {
            return Err(anyhow!(
                "No LLM API key found. Set SOPHTMAXDIVE_API_KEY (or OPENAI_COMPATIBLE_API_KEY / OPENAI_API_KEY)."
            ));
        }

        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model,
            max_tokens,
        })
    }
}

#[derive(Debug, Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    temperature: f32,
}

#[derive(Debug, Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChatChoiceMessage {
    #[serde(default)]
    content: Option<String>,
}

/// Fast text-only LLM call used by Tier-3 cognitive Skill steps (e.g. summarization, extraction)
/// and by the Skill Compiler. No heavy screenshots needed!
pub async fn complete_text(
    cfg: &LlmConfig,
    system: Option<&str>,
    user_prompt: &str,
) -> Result<String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;

    let mut messages = Vec::new();
    if let Some(sys) = system {
        if !sys.trim().is_empty() {
            messages.push(ChatMessage {
                role: "system".to_string(),
                content: sys.to_string(),
            });
        }
    }
    messages.push(ChatMessage {
        role: "user".to_string(),
        content: user_prompt.to_string(),
    });

    let url = format!("{}/chat/completions", cfg.base_url);
    let mut req = client.post(&url).json(&ChatRequest {
        model: cfg.model.clone(),
        messages,
        max_tokens: cfg.max_tokens,
        temperature: 0.2,
    });
    if !cfg.api_key.is_empty() {
        req = req.bearer_auth(&cfg.api_key);
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("LLM request to {}", url))?;
    let status = resp.status();
    let body = resp.text().await?;
    if !status.is_success() {
        return Err(anyhow!("LLM HTTP {}: {}", status, &body[..body.len().min(400)]));
    }

    let parsed: ChatResponse = serde_json::from_str(&body)
        .with_context(|| format!("parse LLM response: {}", &body[..body.len().min(300)]))?;
    let text = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .unwrap_or_default()
        .trim()
        .to_string();

    if text.is_empty() {
        return Err(anyhow!("LLM returned empty text (try increasing SOPHTMAXDIVE_MAX_TOKENS)"));
    }
    Ok(text)
}

/// Fast Tier-1 HTML fetch + clean text extraction for public web pages (used by FetchPageText).
pub async fn fetch_page_text(url: &str, max_chars: usize) -> Result<String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) SophtmaxDive/0.1")
        .build()?;
    let html = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("fetch {}", url))?
        .error_for_status()?
        .text()
        .await?;

    Ok(strip_html_to_text(&html, max_chars))
}

pub fn strip_html_to_text(html: &str, max_chars: usize) -> String {
    // Strip <script> and <style> blocks first, then strip tags and collapse whitespace.
    let mut cleaned = String::with_capacity(html.len().min(max_chars * 2));
    let mut i = 0usize;
    let mut in_tag = false;
    let mut skip_tag: Option<&str> = None;

    while i < html.len() && cleaned.len() < max_chars * 2 {
        let rest = &html[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if let Some(end_tag) = skip_tag {
            if rest.len() >= end_tag.len()
                && rest.is_char_boundary(end_tag.len())
                && rest[..end_tag.len()].eq_ignore_ascii_case(end_tag)
            {
                i += end_tag.len();
                skip_tag = None;
                continue;
            }
            i += ch.len_utf8();
            continue;
        }

        if ch == '<' {
            if rest.len() >= 7
                && rest.is_char_boundary(7)
                && rest[..7].eq_ignore_ascii_case("<script")
            {
                skip_tag = Some("</script>");
                i += 7;
                continue;
            }
            if rest.len() >= 6
                && rest.is_char_boundary(6)
                && rest[..6].eq_ignore_ascii_case("<style")
            {
                skip_tag = Some("</style>");
                i += 6;
                continue;
            }
            in_tag = true;
            cleaned.push(' ');
            i += 1;
            continue;
        }
        if ch == '>' {
            in_tag = false;
            i += 1;
            continue;
        }
        if !in_tag {
            cleaned.push(ch);
        }
        i += ch.len_utf8();
    }

    let mut out = String::with_capacity(max_chars.min(cleaned.len()));
    let mut prev_ws = true;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.len() >= max_chars {
            break;
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}
