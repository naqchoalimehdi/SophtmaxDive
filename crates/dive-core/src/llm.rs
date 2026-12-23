use crate::util::truncate_chars;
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
    crate::util::write_atomic(&path, &serde_json::to_string_pretty(&settings)?)?;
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

pub const DEFAULT_MODEL: &str = "deepseek-v4.1-flash";
const OPENAI_URL: &str = "https://api.openai.com/v1";
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1";
const DASHSCOPE_URL: &str = "https://dashscope-intl.aliyuncs.com/compatible-mode/v1";

impl LlmConfig {
    /// Resolves configuration from environment variables, then from the DPAPI-encrypted saved settings.
    pub fn from_env(model_override: Option<&str>) -> Result<Self> {
        let saved = load_saved_llm_settings().ok().flatten();
        let saved_key = saved
            .as_ref()
            .and_then(|s| s.api_key_dpapi_b64.as_deref())
            .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
            .and_then(|blob| dpapi_unprotect(&blob).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default();
        Self::resolve(
            |name| std::env::var(name).ok(),
            saved.as_ref(),
            &saved_key,
            model_override,
        )
    }

    /// Picks the key and the endpoint *together*, so a key issued by one provider is never sent
    /// to another provider's URL. Blank environment variables count as unset.
    fn resolve(
        env: impl Fn(&str) -> Option<String>,
        saved: Option<&SavedLlmSettings>,
        saved_key: &str,
        model_override: Option<&str>,
    ) -> Result<Self> {
        let env = |name: &str| env(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let env_url = env("SOPHTMAXDIVE_BASE_URL").or_else(|| env("FREEFALL_OPENAI_COMPATIBLE_BASE_URL"));
        let saved_url = saved.map(|s| s.base_url.trim().to_string()).filter(|s| !s.is_empty());

        let (api_key, base_url) = if let Some(key) =
            env("SOPHTMAXDIVE_API_KEY").or_else(|| env("OPENAI_COMPATIBLE_API_KEY"))
        {
            // Our own variables: the user configured key and endpoint for this app.
            (key, env_url.or(saved_url).unwrap_or_else(|| OPENAI_URL.to_string()))
        } else if !saved_key.trim().is_empty() {
            (
                saved_key.trim().to_string(),
                env_url.or(saved_url).unwrap_or_else(|| OPENAI_URL.to_string()),
            )
        } else if let Some(local) = saved_url.clone().filter(|u| env_url.is_none() && is_local_url(u)) {
            // A saved local endpoint (e.g. Ollama) needs no key; don't divert it to a cloud provider.
            (String::new(), local)
        } else if let Some((key, provider_url)) = [
            ("OPENROUTER_API_KEY", OPENROUTER_URL),
            ("OPENAI_API_KEY", OPENAI_URL),
            ("DASHSCOPE_API_KEY", DASHSCOPE_URL),
        ]
        .into_iter()
        .find_map(|(name, url)| env(name).map(|key| (key, url)))
        {
            // Machine-wide provider keys only go to that provider, unless the endpoint
            // was set explicitly through the environment as well.
            (key, env_url.unwrap_or_else(|| provider_url.to_string()))
        } else {
            (
                String::new(),
                env_url.or(saved_url).unwrap_or_else(|| OPENAI_URL.to_string()),
            )
        };

        if api_key.is_empty() && !is_local_url(&base_url) {
            return Err(anyhow!(
                "No LLM API key found. Set SOPHTMAXDIVE_API_KEY (or OPENAI_COMPATIBLE_API_KEY / OPENAI_API_KEY)."
            ));
        }

        let model = model_override
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .or_else(|| env("SOPHTMAXDIVE_MODEL"))
            .or_else(|| saved.map(|s| s.model.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());

        let max_tokens = env("SOPHTMAXDIVE_MAX_TOKENS")
            .and_then(|v| v.parse::<u32>().ok())
            .or_else(|| saved.map(|s| s.max_tokens))
            .filter(|n| *n > 0)
            .unwrap_or(2048);

        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model,
            max_tokens,
        })
    }
}

/// True only when the URL's *host* is this machine (not merely when "localhost" appears in it).
fn is_local_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| matches!(h.as_str(), "localhost" | "127.0.0.1" | "[::1]"))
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
        return Err(anyhow!("LLM HTTP {}: {}", status, truncate_chars(&body, 400)));
    }

    let parsed: ChatResponse = serde_json::from_str(&body)
        .with_context(|| format!("parse LLM response: {}", truncate_chars(&body, 300)))?;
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
    let url = url.trim();
    let url = if url.contains("://") { url.to_string() } else { format!("https://{}", url) };
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) SophtmaxDive/0.1")
        .build()?;
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("fetch {}", url))?
        .error_for_status()?;
    let final_url = resp.url().clone(); // after redirects; relative links resolve against this
    let html = resp.text().await?;

    let text = html_to_text(&html, Some(&final_url), max_chars);
    if text.is_empty() {
        return Err(anyhow!("{} returned no readable text (it may need JavaScript)", url));
    }
    Ok(text)
}

fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn find_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Byte length of the tag at the start of `s` (which begins with `<`), honouring quoted attributes.
fn tag_len(s: &str) -> usize {
    let mut quote = None;
    for (i, b) in s.bytes().enumerate() {
        match (quote, b) {
            (Some(q), _) if q == b => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return i + 1,
            _ => {}
        }
    }
    // Unbalanced quote: fall back to the first '>' so one bad tag does not swallow the page.
    s.find('>').map_or(s.len(), |i| i + 1)
}

/// Decodes one HTML entity at the start of `s`; returns the character and its source length.
fn decode_entity(s: &str) -> Option<(char, usize)> {
    let end = s.bytes().take(12).position(|b| b == b';')?;
    let name = s.get(1..end)?;
    let ch = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "hellip" => '…',
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((ch, end + 1))
}

/// Links with shorter text ("hide", "login", "3 hours ago") are navigation; their addresses
/// would crowd the real content out of the character limit.
const MIN_LINK_TEXT: usize = 15;

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        let (decoded, len) = match ch {
            '&' => decode_entity(rest).unwrap_or(('&', 1)),
            c => (c, c.len_utf8()),
        };
        out.push(decoded);
        rest = &rest[len..];
    }
    out
}

/// Value of an attribute in a tag such as `<a class=x href="...">`.
fn attr_value(tag: &str, wanted: &str) -> Option<String> {
    let mut rest = tag.trim_end_matches('>').split_once(|c: char| c.is_whitespace())?.1;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let name_len = rest.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(rest.len());
        let name = &rest[..name_len];
        rest = rest[name_len..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            if let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let body = &after[1..];
                let end = body.find(quote).unwrap_or(body.len());
                value = &body[..end];
                rest = body.get(end + 1..).unwrap_or("");
            } else {
                let end = after.find(char::is_whitespace).unwrap_or(after.len());
                value = &after[..end];
                rest = &after[end..];
            }
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(decode_entities(value.trim()));
        }
    }
}

/// Absolute web address of a link, or None for in-page anchors, `javascript:`, `mailto:` etc.
fn link_url(tag: &str, base: &reqwest::Url) -> Option<String> {
    let href = attr_value(tag, "href").filter(|h| !h.is_empty() && !h.starts_with('#'))?;
    let url = base.join(&href).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// Text only, without link addresses.
pub fn strip_html_to_text(html: &str, max_chars: usize) -> String {
    html_to_text(html, None, max_chars)
}

/// Extracts readable text: drops comments, scripts, styles and tags, decodes entities, and
/// collapses whitespace. Returns at most `max_chars` characters.
///
/// With `base`, each link's absolute address follows its text as `text [https://...]`
/// (once per address, never cut off half-way).
pub fn html_to_text(html: &str, base: Option<&reqwest::Url>, max_chars: usize) -> String {
    const SKIPPED: &[&str] = &["script", "style", "noscript", "svg", "template"];
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    let mut rest = html;
    // Address of the link being read, and where its text starts in `out`.
    let mut open_link: Option<(String, usize)> = None;
    let mut seen_links = std::collections::HashSet::new();

    'scan: while let Some(ch) = rest.chars().next() {
        let (decoded, len) = match ch {
            '<' if rest.starts_with("<!--") => {
                rest = rest.find("-->").map_or("", |i| &rest[i + 3..]);
                pending_space = true;
                continue;
            }
            '<' if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) => {
                let tag = &rest[..tag_len(rest)];
                rest = &rest[tag.len()..];
                pending_space = true;
                let is_tag = |prefix: &str| {
                    starts_with_ignore_case(tag, prefix)
                        && tag[prefix.len()..].starts_with(|c: char| c.is_whitespace() || c == '>')
                };
                if is_tag("<a") {
                    open_link = base.and_then(|b| link_url(tag, b)).map(|url| (url, out.len()));
                } else if is_tag("</a") {
                    if let Some((url, start)) = open_link.take() {
                        let len = url.chars().count() + 3; // " [" + "]"
                        if out[start..].trim().chars().count() >= MIN_LINK_TEXT
                            && count + len <= max_chars
                            && seen_links.insert(url.clone())
                        {
                            out.push_str(&format!(" [{}]", url));
                            count += len;
                        }
                    }
                }
                for name in SKIPPED {
                    let is_this = starts_with_ignore_case(&tag[1..], name)
                        && !tag[1 + name.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-');
                    if is_this && !tag.ends_with("/>") {
                        let close = format!("</{}", name);
                        // Leave the closing tag itself for the next iteration.
                        rest = find_ignore_case(rest, &close).map_or("", |i| &rest[i..]);
                        continue 'scan;
                    }
                }
                continue;
            }
            '&' => decode_entity(rest).unwrap_or(('&', 1)),
            c => (c, c.len_utf8()),
        };
        rest = &rest[len..];
        if decoded.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && count > 0 {
            if count + 1 >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
        }
        pending_space = false;
        if count >= max_chars {
            break;
        }
        out.push(decoded);
        count += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn resolve(env: &[(&str, &str)], saved: Option<(&str, &str)>) -> Result<LlmConfig> {
        let env: HashMap<String, String> =
            env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let settings = saved.map(|(url, _)| SavedLlmSettings {
            base_url: url.to_string(),
            model: String::new(),
            max_tokens: 1000,
            api_key_dpapi_b64: None,
        });
        LlmConfig::resolve(
            |k| env.get(k).cloned(),
            settings.as_ref(),
            saved.map_or("", |(_, key)| key),
            None,
        )
    }

    #[test]
    fn provider_keys_never_go_to_another_provider() {
        // Used to send the OpenAI key to the saved DashScope endpoint.
        let cfg = resolve(&[("OPENAI_API_KEY", "sk-openai")], Some((DASHSCOPE_URL, "sk-saved"))).unwrap();
        assert_eq!((cfg.api_key.as_str(), cfg.base_url.as_str()), ("sk-saved", DASHSCOPE_URL));

        let cfg = resolve(&[("OPENAI_API_KEY", "sk-openai")], Some((DASHSCOPE_URL, ""))).unwrap();
        assert_eq!((cfg.api_key.as_str(), cfg.base_url.as_str()), ("sk-openai", OPENAI_URL));

        let cfg = resolve(&[("OPENAI_API_KEY", "sk-openai"), ("DASHSCOPE_API_KEY", "sk-ds")], None).unwrap();
        assert_eq!((cfg.api_key.as_str(), cfg.base_url.as_str()), ("sk-openai", OPENAI_URL));
    }

    #[test]
    fn app_specific_env_wins_and_blank_env_is_ignored() {
        let cfg = resolve(&[("SOPHTMAXDIVE_API_KEY", "mine")], Some((DASHSCOPE_URL, "saved"))).unwrap();
        assert_eq!(cfg.api_key, "mine");
        let cfg = resolve(&[("SOPHTMAXDIVE_API_KEY", " ")], Some((DASHSCOPE_URL, "saved"))).unwrap();
        assert_eq!(cfg.api_key, "saved");
        assert_eq!(cfg.model, DEFAULT_MODEL);
    }

    #[test]
    fn keyless_is_only_allowed_for_local_hosts() {
        assert!(resolve(&[("SOPHTMAXDIVE_BASE_URL", "http://localhost:11434/v1")], None).is_ok());
        assert!(resolve(&[("SOPHTMAXDIVE_BASE_URL", "https://evil.example/localhost")], None).is_err());
        assert!(resolve(&[], None).is_err());

        let ollama = "http://localhost:11434/v1";
        let cfg = resolve(&[("OPENAI_API_KEY", "sk-openai")], Some((ollama, ""))).unwrap();
        assert_eq!((cfg.api_key.as_str(), cfg.base_url.as_str()), ("", ollama));
    }

    #[test]
    fn html_drops_markup_scripts_and_comments() {
        let html = r#"<head><style>a>b{}</style><SCRIPT>if (a<b) x();</SCRIPT></head>
            <!-- hidden > still hidden --><p title="a > b">Hello,&nbsp;<b>world</b></p><p>1 < 2</p>"#;
        assert_eq!(strip_html_to_text(html, 500), "Hello, world 1 < 2");
    }

    #[test]
    fn links_keep_their_absolute_address() {
        let base = reqwest::Url::parse("https://news.example/front/").unwrap();
        let text = |html: &str, max| html_to_text(html, Some(&base), max);
        assert_eq!(
            text(r#"<A class=t HREF='/item?id=1&amp;p=2'><b>A long enough headline</b></A> 5 points"#, 200),
            "A long enough headline [https://news.example/item?id=1&p=2] 5 points"
        );
        assert_eq!(
            text("<a href=https://other.example/x>Another long headline</a>", 200),
            "Another long headline [https://other.example/x]"
        );
        // Navigation, non-web links, look-alike attributes and tags, and repeats add nothing.
        for html in [
            "<a href='/login'>login</a>",
            "<a href='#top'>Back to the top of page</a>",
            "<a href='javascript:x()'>Run this nice script</a>",
            "<a data-href='/x'>No real address in here</a>",
            "<abbr href='/x'>An abbreviation, not a link</abbr>",
        ] {
            assert!(!text(html, 200).contains('['), "{html}");
        }
        let twice = "<a href='/a'>The very same headline</a> ".repeat(2);
        assert_eq!(text(&twice, 200).matches('[').count(), 1);
    }

    #[test]
    fn link_addresses_are_never_cut_off() {
        let base = reqwest::Url::parse("https://news.example/").unwrap();
        let html = "<a href='/a/long/path'>A long enough headline</a> more";
        for max in 0..80 {
            let text = html_to_text(html, Some(&base), max);
            assert!(text.chars().count() <= max);
            assert!(!text.contains('[') || text.contains("[https://news.example/a/long/path]"), "{text}");
        }
    }

    #[test]
    fn html_entities_decode_once() {
        assert_eq!(strip_html_to_text("&amp;lt; &#8217;&#x41; &bogus; R&D", 100), "&lt; ’A &bogus; R&D");
    }

    #[test]
    fn html_limit_counts_text_not_markup() {
        // Heavily nested markup used to exhaust the budget before any text was reached.
        let html = format!("{}The story", "<div>\n   </div>".repeat(5000));
        assert_eq!(strip_html_to_text(&html, 100), "The story");
        assert_eq!(strip_html_to_text("خبریں آج", 5), "خبریں");
    }
}
