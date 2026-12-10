//! Incremental plain-text parser for headless CLI login streams (`agy`, `codex`, `grok`, `pi`).
//!
//! Extracts OAuth authorization URLs, device verification codes, informational notices/links,
//! numbered menus, TUI arrow-key selectors, and line/secret/authorization-code prompts without
//! ever exposing raw credentials.

use liftgate_headless_pty::strip_ansi_and_controls;
use liftgate_login_sessions::{
    LoginPrompt, LoginPromptKind, LoginPromptOption, sanitize_diagnostic, sanitize_login_url,
};

const MAX_TRANSCRIPT_BYTES: usize = 24 * 1024;

/// Discovered notice link or status hint emitted by the CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedNotice {
    pub message: String,
    pub link_label: Option<String>,
    pub link_url: Option<String>,
}

/// Snapshot of structured challenges parsed after feeding a new PTY chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedLoginDiff {
    pub auth_url: Option<String>,
    pub device_code: Option<String>,
    pub prompt: Option<LoginPrompt>,
    pub notices: Vec<ParsedNotice>,
}

/// Stateful incremental parser across chunked PTY output.
pub struct LoginStreamParser {
    transcript: String,
    scanned_offset: usize,
    next_prompt_seq: u32,
    last_prompt_signature: Option<String>,
    current_auth_url: Option<String>,
    current_device_code: Option<String>,
}

impl Default for LoginStreamParser {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginStreamParser {
    #[must_use]
    pub fn new() -> Self {
        Self {
            transcript: String::new(),
            scanned_offset: 0,
            next_prompt_seq: 1,
            last_prompt_signature: None,
            current_auth_url: None,
            current_device_code: None,
        }
    }

    /// Call whenever the user answers an active prompt so subsequent identical prompt questions
    /// (for example on validation retry) receive a fresh sequence number.
    pub fn reset_active_prompt(&mut self) {
        self.last_prompt_signature = None;
        self.scanned_offset = self.transcript.len();
    }

    /// Returns a sanitized tail diagnostic suitable for failure reporting when the CLI exits nonzero.
    #[must_use]
    pub fn tail_diagnostic(&self) -> String {
        let lines: Vec<&str> = self
            .transcript
            .lines()
            .map(str::trim)
            .filter(|l| {
                !l.is_empty()
                    && !l.starts_with("[LIFTGATE_AUTH_URL]")
                    && !l.starts_with("Select ↑/↓")
                    && !l.starts_with("Welcome to Codex")
            })
            .collect();
        let start = lines.len().saturating_sub(4);
        let joined = lines.get(start..).unwrap_or(&[]).join(" · ");
        sanitize_diagnostic(&joined)
    }

    /// Appends a raw PTY output chunk and extracts any newly surfaced URL, device code, notices,
    /// or interactive prompt.
    pub fn feed(&mut self, raw_chunk: &str) -> ParsedLoginDiff {
        let clean = strip_ansi_and_controls(raw_chunk);
        if clean.is_empty() {
            return ParsedLoginDiff::default();
        }
        self.transcript.push_str(&clean);
        if self.transcript.len() > MAX_TRANSCRIPT_BYTES {
            let excess = self.transcript.len() - MAX_TRANSCRIPT_BYTES;
            let cut = self
                .transcript
                .char_indices()
                .find(|(idx, _)| *idx >= excess)
                .map_or(0, |(idx, _)| idx);
            self.transcript.drain(..cut);
            self.scanned_offset = self.scanned_offset.saturating_sub(cut);
        }

        let recent_window = self
            .transcript
            .get(self.scanned_offset..)
            .unwrap_or(&self.transcript)
            .to_owned();
        let mut diff = ParsedLoginDiff::default();

        self.extract_urls_and_codes(&recent_window, &mut diff);
        if let Some(prompt) = self.detect_prompt(&recent_window) {
            diff.prompt = Some(prompt);
        }
        diff
    }

    fn extract_urls_and_codes(&mut self, window: &str, diff: &mut ParsedLoginDiff) {
        let lines: Vec<&str> = window.lines().collect();
        for (idx, raw_line) in lines.iter().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }

            // 1. Pi device-code one-liner: `Open https://... and enter code: XXXX-XXXX`
            if let Some(rest) = line.strip_prefix("Open ")
                && let Some((url_part, code_part)) = rest.split_once(" and enter code:")
                && let Some(safe_url) = sanitize_login_url(url_part.trim())
            {
                let code = clean_device_code(code_part);
                self.set_auth_url(safe_url, diff);
                if let Some(code) = code {
                    self.set_device_code(code, diff);
                }
                continue;
            }

            // 2. Codex device-code two-line block:
            //    `2. Enter this one-time code (expires in 15 minutes)`
            //    `   UK2R-HAD3I`
            if (line.contains("Enter this one-time code") || line.contains("one-time code"))
                && let Some(next_raw) = lines.get(idx + 1)
                && let Some(code) = clean_device_code(next_raw)
            {
                self.set_device_code(code, diff);
            }

            // 3. Intercepted `$BROWSER` helper line: `[LIFTGATE_AUTH_URL] https://...`
            if let Some(rest) = line.strip_prefix("[LIFTGATE_AUTH_URL]")
                && let Some(safe_url) = sanitize_login_url(rest.trim())
                && !is_documentation_url(&safe_url)
            {
                self.set_auth_url(safe_url, diff);
                continue;
            }

            // 4. Terms / informational lines with labeled URL: `Label: https://...`
            if let Some((label, url_candidate)) = line.split_once(": https://") {
                let full_url = format!("https://{}", url_candidate.trim());
                if is_documentation_url(&full_url)
                    && let Some(safe_url) = sanitize_login_url(&full_url)
                {
                    diff.notices.push(ParsedNotice {
                        message: label.trim().to_owned(),
                        link_label: Some(label.trim().to_owned()),
                        link_url: Some(safe_url),
                    });
                    continue;
                }
            }

            if line.starts_with("Requests on the Google AI Ultra plan")
                || line.starts_with("This sign-in goes through Cursor")
                || line.starts_with("Amazon Bedrock supports")
            {
                diff.notices.push(ParsedNotice {
                    message: line.to_owned(),
                    link_label: None,
                    link_url: None,
                });
            }

            // 5. Standalone OAuth URL lines (ignore callback placeholder inside prompt `(...):`).
            if (line.starts_with("https://") || line.starts_with("http://"))
                && !line.ends_with(':')
                && let Some(first_tok) = line.split_whitespace().next()
                && let Some(safe_url) = sanitize_login_url(first_tok)
                && !is_documentation_url(&safe_url)
                && !is_local_callback_listener_notice(line, &safe_url)
            {
                self.set_auth_url(safe_url, diff);
            }
        }
    }

    fn set_auth_url(&mut self, url: String, diff: &mut ParsedLoginDiff) {
        if self.current_auth_url.as_deref() != Some(url.as_str()) {
            self.current_auth_url = Some(url.clone());
            diff.auth_url = Some(url);
        }
    }

    fn set_device_code(&mut self, code: String, diff: &mut ParsedLoginDiff) {
        if self.current_device_code.as_deref() != Some(code.as_str()) {
            self.current_device_code = Some(code.clone());
            diff.device_code = Some(code);
        }
    }

    fn detect_prompt(&mut self, window: &str) -> Option<LoginPrompt> {
        let trimmed_end = window.trim_end_matches([' ', '\t']);
        if trimmed_end.is_empty() {
            return None;
        }

        // A. TUI arrow-key menu (`grok login`):
        //    Choose a sign-in method
        //    ▶ Sign in with Cursor
        //      Sign in with Grok
        //    Select ↑/↓ | Continue Enter | Cancel Esc
        if let Some(tui_prompt) = self.parse_tui_arrow_menu(trimmed_end) {
            return self.emit_unique_prompt(tui_prompt);
        }

        // B. Numbered menu (`pi auth login` `Select 1-N:`):
        if let Some(num_prompt) = self.parse_numbered_select(trimmed_end) {
            return self.emit_unique_prompt(num_prompt);
        }

        // C. Trailing line prompt ending with `:` (e.g. `Paste the authorization code...:` or
        //    `Enter Anthropic API key: ` or `Continue with Google...: (http://127.0.0.1:...): `).
        let last_line = trimmed_end.lines().rev().find(|l| !l.trim().is_empty())?;
        let line = last_line.trim();
        if !line.ends_with(':') {
            return None;
        }
        // Ignore pure headers that precede a URL or option list on the next chunk (`Open this URL to sign in:`).
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("open this url")
            || lower.starts_with("open this link")
            || lower.starts_with("if your browser did not open")
            || lower.starts_with("follow these steps")
            || lower.starts_with("providers:")
            || lower.starts_with("other sign-in methods:")
            || (lower.starts_with("select ") && lower.contains("method:"))
        {
            return None;
        }

        let (msg, placeholder) = split_trailing_placeholder(line.trim_end_matches(':').trim());
        let msg_lower = msg.to_ascii_lowercase();
        let kind = if msg_lower.contains("authorization code")
            || msg_lower.contains("callback url")
            || msg_lower.contains("redirect url")
            || msg_lower.contains("final url")
            || msg_lower.contains("page you land on")
            || (msg_lower.contains("paste the code") && !msg_lower.contains("api key"))
        {
            LoginPromptKind::AuthCode
        } else if msg_lower.contains("api key")
            || msg_lower.contains("bearer token")
            || msg_lower.contains("copilot token")
            || msg_lower.contains("face token")
            || msg_lower.contains("secret")
            || msg_lower.contains("password")
        {
            LoginPromptKind::Secret
        } else {
            LoginPromptKind::Text
        };
        let allow_empty =
            msg_lower.contains("blank for ") || msg_lower.contains("press enter to continue");

        self.emit_unique_prompt(PromptCandidate {
            kind,
            message: msg,
            placeholder,
            allow_empty,
            options: Vec::new(),
        })
    }

    fn parse_tui_arrow_menu(&self, window: &str) -> Option<PromptCandidate> {
        if !window.contains("Select ↑/↓") && !window.contains("Continue Enter") {
            return None;
        }
        // If a selection checkmark (`✓ `) already appeared after the last menu header, the menu is done.
        let last_choose = window.rfind("Choose a sign-in method")?;
        let block = window.get(last_choose..)?;
        if block.contains("✓ ") {
            return None;
        }
        let mut options = Vec::new();
        for raw in block.lines().skip(1) {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with("Select ") {
                continue;
            }
            let label = trimmed
                .strip_prefix('▶')
                .or_else(|| trimmed.strip_prefix('>'))
                .map_or(trimmed, str::trim);
            if !label.is_empty() {
                options.push(LoginPromptOption {
                    id: format!("tui:{}", options.len()),
                    label: label.to_owned(),
                    description: None,
                });
            }
        }
        if options.is_empty() {
            return None;
        }
        Some(PromptCandidate {
            kind: LoginPromptKind::Select,
            message: "Choose a sign-in method".to_owned(),
            placeholder: None,
            allow_empty: false,
            options,
        })
    }

    fn parse_numbered_select(&self, window: &str) -> Option<PromptCandidate> {
        let lines: Vec<&str> = window
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let last = *lines.last()?;
        let rest = last.strip_prefix("Select 1-")?;
        let count_str = rest.strip_suffix(':')?.trim();
        let count: usize = count_str.parse().ok()?;
        if count == 0 || count > 32 {
            return None;
        }

        let mut options = Vec::with_capacity(count);
        let mut title = "Select an option".to_owned();
        for idx in (0..lines.len().saturating_sub(1)).rev() {
            let line = lines[idx];
            if let Some((num_part, body)) = line.split_once(". ")
                && let Ok(n) = num_part.parse::<usize>()
                && (1..=count).contains(&n)
            {
                let (label, desc) = match body.split_once(" - ") {
                    Some((l, d)) => (l.trim().to_owned(), Some(d.trim().to_owned())),
                    None => (body.trim().to_owned(), None),
                };
                options.push(LoginPromptOption {
                    id: n.to_string(),
                    label,
                    description: desc,
                });
                if options.len() == count {
                    if idx > 0 {
                        title = lines[idx - 1].trim_end_matches(':').to_owned();
                    }
                    break;
                }
            }
        }
        if options.len() != count {
            return None;
        }
        options.reverse();
        Some(PromptCandidate {
            kind: LoginPromptKind::Select,
            message: title,
            placeholder: None,
            allow_empty: false,
            options,
        })
    }

    fn emit_unique_prompt(&mut self, spec: PromptCandidate) -> Option<LoginPrompt> {
        let PromptCandidate {
            kind,
            message,
            placeholder,
            allow_empty,
            options,
        } = spec;
        let sig = format!("{kind:?}|{message}|{}", options.len());
        if self.last_prompt_signature.as_deref() == Some(sig.as_str()) {
            return None;
        }
        self.last_prompt_signature = Some(sig);
        let seq = self.next_prompt_seq;
        self.next_prompt_seq = self.next_prompt_seq.saturating_add(1);
        Some(LoginPrompt {
            seq,
            kind,
            message,
            placeholder,
            allow_empty,
            options,
        })
    }
}

struct PromptCandidate {
    kind: LoginPromptKind,
    message: String,
    placeholder: Option<String>,
    allow_empty: bool,
    options: Vec<LoginPromptOption>,
}

fn clean_device_code(raw: &str) -> Option<String> {
    let tok = raw.split_whitespace().next()?;
    let valid = (4..=24).contains(&tok.len())
        && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && tok
            .chars()
            .any(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    valid.then(|| tok.to_owned())
}

fn is_documentation_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("ai.google.dev/gemini-api/terms")
        || lower.contains("docs.aws.amazon.com/")
        || lower.contains("help.openai.com/")
        || lower.contains("docs.qwencloud.com/")
        || lower.contains("pi.dev/schemas/")
}

fn is_local_callback_listener_notice(line: &str, url: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("starting local login server")
        || lower.contains("listening for ")
        || url.starts_with("http://localhost:")
        || url.starts_with("http://127.0.0.1:")
}

/// Splits `"Prompt message (placeholder)"` into `("Prompt message", Some("placeholder"))` when a
/// trailing parenthetical hint is present (`auth-login.js` appends ` (${placeholder}): `).
fn split_trailing_placeholder(stem: &str) -> (String, Option<String>) {
    if let Some(without_close) = stem.strip_suffix(')')
        && let Some(open_idx) = without_close.rfind(" (")
    {
        let head = without_close.get(..open_idx).unwrap_or(stem).trim();
        let hint = without_close.get(open_idx + 2..).unwrap_or("").trim();
        // Keep meaningful instructions like `(blank for github.com)` inside `message`, while
        // extracting pure example placeholders like `(company.ghe.com)` or `(http://127.0.0.1:...)`.
        let lower_hint = hint.to_ascii_lowercase();
        if !head.is_empty()
            && !hint.is_empty()
            && !lower_hint.starts_with("blank ")
            && !lower_hint.starts_with("optional")
            && !lower_hint.starts_with("or ")
        {
            return (head.to_owned(), Some(hint.to_owned()));
        }
    }
    (stem.to_owned(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pi_google_ai_ultra_url_terms_notice_and_remote_callback_prompt() {
        let mut parser = LoginStreamParser::new();
        let pty = "Open this URL to sign in:\r\n  https://accounts.google.com/o/oauth2/v2/auth?client_id=1023&redirect_uri=http%3A%2F%2F127.0.0.1%3A60813%2Foauth2callback&state=abc\r\nRequests on the Google AI Ultra plan follow Google's Unpaid Services terms: Google may log and review prompts and responses.\r\n  Unpaid Services terms: https://ai.google.dev/gemini-api/terms#unpaid-services\r\n\x1b[1G\x1b[0JContinue with Google in your browser. If the browser is on another machine, paste the final URL from its address bar here: (http://127.0.0.1:60813/oauth2callback): \x1b[165G";
        let diff = parser.feed(pty);
        assert!(
            diff.auth_url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://accounts.google.com/o/oauth2/v2/auth")),
            "{diff:?}"
        );
        assert!(
            diff.notices.iter().any(|n| n.link_url.as_deref()
                == Some("https://ai.google.dev/gemini-api/terms#unpaid-services")),
            "{diff:?}"
        );
        let prompt = diff.prompt.expect("remote callback prompt");
        assert_eq!(prompt.kind, LoginPromptKind::AuthCode);
        assert_eq!(
            prompt.placeholder.as_deref(),
            Some("http://127.0.0.1:60813/oauth2callback")
        );
    }

    #[test]
    fn parses_agy_acp_login_and_codex_device_code_and_grok_tui_selector() {
        // 1. agy acp --login
        let mut agy = LoginStreamParser::new();
        let d1 = agy.feed(
            "Open this link in a browser to log in with Google:\r\n\r\n  https://accounts.google.com/o/oauth2/auth?client_id=1071&state=xyz\r\n\r\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:\r\n",
        );
        assert!(d1.auth_url.is_some());
        assert_eq!(d1.prompt.unwrap().kind, LoginPromptKind::AuthCode);

        // 2. codex login --device-auth
        let mut codex = LoginStreamParser::new();
        let d2 = codex.feed(
            "\r\nWelcome to Codex [v\x1b[90m0.176.0\x1b[0m]\r\n1. Open this link in your browser and sign in to your account\r\n   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\r\n\r\n2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\r\n   \x1b[94mUK2R-HAD3I\x1b[0m\r\n",
        );
        assert_eq!(
            d2.auth_url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(d2.device_code.as_deref(), Some("UK2R-HAD3I"));

        // 3. grok login TUI selector -> selection -> auth URL
        let mut grok = LoginStreamParser::new();
        let d3 = grok.feed(
            "\x1b[?25l\x1b[1G\x1b[JChoose a sign-in method\r\n▶ Sign in with Cursor\r\n  Sign in with Grok\r\n\r\nSelect ↑/↓ | Continue Enter | Cancel Esc\r\n",
        );
        let menu = d3.prompt.expect("grok TUI menu");
        assert_eq!(menu.kind, LoginPromptKind::Select);
        assert_eq!(menu.options.len(), 2);
        assert_eq!(menu.options[0].id, "tui:0");
        assert_eq!(menu.options[1].label, "Sign in with Grok");

        grok.reset_active_prompt();
        let d4 = grok.feed(
            "\x1b[5F\x1b[J✓ Sign in with Grok\r\nOpen this URL in a browser to sign in:\r\n\r\n  https://cursor.com/api/auth/login?redirect_uri=%2FloginDeepControl\r\n\r\nWaiting for the sign-in to finish...\r\n",
        );
        assert_eq!(
            d4.auth_url.as_deref(),
            Some("https://cursor.com/api/auth/login?redirect_uri=%2FloginDeepControl")
        );
        assert!(d4.prompt.is_none());
    }

    #[test]
    fn parses_pi_github_copilot_optional_domain_numbered_select_and_secret_prompts() {
        let mut gh = LoginStreamParser::new();
        let d1 = gh.feed(
            "\x1b[1G\x1b[0JGitHub Enterprise URL/domain (blank for github.com) (company.ghe.com): \x1b[72G",
        );
        let p1 = d1.prompt.expect("ghe domain prompt");
        assert_eq!(p1.kind, LoginPromptKind::Text);
        assert!(p1.allow_empty);
        assert_eq!(p1.placeholder.as_deref(), Some("company.ghe.com"));

        gh.reset_active_prompt();
        let d2 = gh.feed(
            "Open https://github.com/login/device and enter code: ABCD-1234\r\nWaiting for authentication...\r\n",
        );
        assert_eq!(
            d2.auth_url.as_deref(),
            Some("https://github.com/login/device")
        );
        assert_eq!(d2.device_code.as_deref(), Some("ABCD-1234"));

        let mut bedrock = LoginStreamParser::new();
        let d3 = bedrock.feed(
            "Select Amazon Bedrock authentication method:\r\n  1. Bearer token\r\n  2. AWS profile\r\n  3. Existing AWS credential chain\r\nSelect 1-3: ",
        );
        let sel = d3.prompt.expect("numbered select");
        assert_eq!(sel.kind, LoginPromptKind::Select);
        assert_eq!(sel.options.len(), 3);
        assert_eq!(sel.options[0].label, "Bearer token");

        bedrock.reset_active_prompt();
        let d4 = bedrock.feed("Enter Amazon Bedrock bearer token: ");
        assert_eq!(d4.prompt.unwrap().kind, LoginPromptKind::Secret);
    }
}
