//! Publish one issue and one matching Markdown document from a native
//! assistant turn. This operation is never exported in the gateway catalog.
#![forbid(unsafe_code)]

mod github;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

const REPO: &str = "https://github.com/acking-you/liftgate/issues";
const MAX_FILE: usize = 120 * 1024;
// One destination for all topics. Keep the duplicate check and create
// together, without blocking conversation, reads or artifact uploads.
static CREATE: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    title: String,
    body: String,
    findings: String,
    pub task_ids: Vec<String>,
}

pub struct Submission {
    title: String,
    body: String,
    document: String,
}

fn private_address(line: &str) -> bool {
    line.contains("::1")
        || line
            .split(|ch: char| !ch.is_ascii_digit() && ch != '.')
            .filter_map(|value| value.trim_matches('.').parse::<std::net::Ipv4Addr>().ok())
            .any(|ip| ip.is_private() || ip.is_loopback() || ip.is_link_local())
}

// Machine data comes from a strict projection, never raw logs. Scrub each
// string before JSON escaping and redact whole suspicious lines, including
// authorization values containing spaces. Do the same for the agent's prose.
fn scrub(text: &str, private: &[&str]) -> String {
    if text.contains("PRIVATE KEY-----") {
        return "[redacted]".into();
    }
    text.lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            let sensitive = private
                .iter()
                .any(|key| !key.is_empty() && line.contains(key))
                || [
                    "authorization",
                    "cookie",
                    "bearer ",
                    "api_key",
                    "api-key",
                    "apikey",
                    "access_token",
                    "refresh_token",
                    "password",
                    "secret",
                    "github_pat_",
                    "ghp_",
                    "gho_",
                    "ghu_",
                    "ghs_",
                    "ghr_",
                    "glpat-",
                    "xoxb-",
                    "xoxp-",
                    "/users/",
                    "/home/",
                    "/private/var/",
                    "/var/folders/",
                    "/tmp/",
                    ":\\",
                    "data:image",
                    "data:application",
                    "localhost",
                ]
                .iter()
                .any(|word| lower.contains(word))
                || private_address(&lower)
                || lower.match_indices("token").any(|(at, key)| {
                    lower.get(at + key.len()..).is_some_and(|rest| {
                        rest.trim_start_matches(['\'', '"', ' ', '\t'])
                            .starts_with(['=', ':'])
                    })
                })
                || lower.split_whitespace().any(|part| {
                    part.split_once('@')
                        .is_some_and(|(_, host)| host.contains('.'))
                        || part.contains("://") && part.contains('@')
                        || part.match_indices("sk-").any(|(at, _)| {
                            part.len().saturating_sub(at) >= 16
                                && !part
                                    .get(..at)
                                    .and_then(|s| s.chars().next_back())
                                    .is_some_and(|ch| ch.is_ascii_alphanumeric())
                        })
                        || part
                            .split(|ch: char| !ch.is_ascii_alphanumeric())
                            .any(|s| s.len() > 48)
                        || part.contains("://") && part.contains('?')
                });
            if sensitive { "[redacted]" } else { line }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact(value: &mut Value, private: &[&str]) {
    match value {
        Value::String(text) => *text = scrub(text, private),
        Value::Object(map) => map.values_mut().for_each(|v| redact(v, private)),
        Value::Array(items) => items.iter_mut().for_each(|v| redact(v, private)),
        Value::Bool(_) | Value::Null | Value::Number(_) => {}
    }
}

impl Request {
    /// Receives only the matched diagnostic records collected by the gateway.
    /// Keep the detailed evidence in the artifact, separate from the body.
    pub fn prepare(
        self,
        mut diagnostics: Value,
        private: &[&str],
    ) -> Result<Submission, &'static str> {
        let title = self.title.trim();
        if title.is_empty()
            || title.len() > 256
            || title.contains(['\r', '\n'])
            || self.body.trim().is_empty()
            || self.body.len() > 24000
            || self.findings.trim().is_empty()
            || self.findings.len() > 12000
        {
            return Err("Provide a concise title, issue body and detailed findings");
        }
        let title = scrub(title, private);
        let body = scrub(&self.body, private);
        let findings = scrub(&self.findings, private);
        let empty = |value: &str| {
            value
                .lines()
                .all(|line| line.trim().is_empty() || line == "[redacted]")
        };
        if empty(&title) || empty(&body) || empty(&findings) {
            return Err("Remove sensitive material and provide a sanitized summary");
        }
        redact(&mut diagnostics, private);
        let machine = serde_json::to_string_pretty(&diagnostics)
            .map_err(|_| "Could not encode diagnostics")?;
        let render = |machine: &str| {
            format!(
                "# Liftgate diagnostics\n\n{findings}\n\n## Gateway evidence\n\n```json\n{machine}\n```\n"
            )
        };
        let mut document = render(&machine);
        if document.len() > MAX_FILE {
            // Preserve related retries before asking the agent to narrow them.
            document = render(
                &serde_json::to_string(&diagnostics).map_err(|_| "Could not encode diagnostics")?,
            );
        }
        if document.len() > MAX_FILE {
            return Err(
                "Narrow the selection to the most relevant attempts. No issue was submitted.",
            );
        }
        let body = format!(
            "{}\n\n<!-- liftgate-report {} -->",
            body.trim(),
            Uuid::new_v4()
        );
        Ok(Submission {
            title,
            body,
            document,
        })
    }
}

impl Submission {
    /// Called at most once by the turn-scoped relay. An uncertain outcome
    /// preserves known links so neither a stop nor a retry implies rollback.
    /// Wait for a durable receipt before each public write.
    pub async fn file<F: Future<Output = bool> + Send>(
        self,
        record: impl Fn(&'static str, Option<u64>, Option<u64>) -> F,
    ) -> Result<Value, &'static str> {
        let creation = CREATE.lock().await;
        let existing = github::existing(&self.title).await.map_err(|_| {
            "Cannot check GitHub. Check gh installation, sign-in and connectivity. Nothing submitted."
        })?;
        if let Some(issue) = existing {
            record("issue_duplicate", Some(issue), None).await;
            return Ok(
                json!({"duplicate":true,"issue":format!("{REPO}/{issue}"),"submitted":false}),
            );
        }
        if !record("issue_submit", None, None).await {
            return Err("Could not save submission state. Nothing submitted.");
        }
        let issue = match github::create(&self.title, &self.body).await {
            Ok(issue) => issue,
            Err(_) => {
                let found = github::existing(&self.title).await.ok().flatten();
                if let Some(issue) = found
                    && github::confirm(issue, &self.title, &self.body)
                        .await
                        .is_ok()
                {
                    issue
                } else {
                    record("issue_failed", found, None).await;
                    return Ok(
                        json!({"issue":found.map(|id|format!("{REPO}/{id}")),"verified":false,
                        "error":"Issue creation not confirmed. Check GitHub before any retry. No attachment attempted."}),
                    );
                }
            }
        };
        drop(creation);
        let url = format!("{REPO}/{issue}");
        if !record("issue_upload", Some(issue), None).await {
            return Ok(json!({"issue":url,"verified":false,
                "error":"Issue created. Could not save the receipt. No attachment attempted. Never recreate the issue."}));
        }
        let artifact = github::attach(issue, &self.document).await.ok();
        record("issue_verify", Some(issue), artifact).await;
        match github::verify(issue, &self.title, artifact, &self.document).await {
            Ok(file) => {
                record("issue_verified", Some(issue), Some(file)).await;
                Ok(
                    json!({"issue":url,"artifact":format!("{url}/artifacts/{file}"),"verified":true}),
                )
            }
            Err(_) => {
                record("issue_failed", Some(issue), artifact).await;
                Ok(
                    json!({"issue":url,"artifact":artifact.map(|id|format!("{url}/artifacts/{id}")),
                        "verified":false,"error":"Issue created. Diagnostic artifact unverified. Check issue artifacts and permissions. Never recreate the issue."}),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_issue_and_artifact_exclude_credentials() -> Result<(), &'static str> {
        let private = ["fixture-gateway", "fixture-relay"];
        let request = |title: &str| Request {
            title: title.to_owned(),
            body: "Tool call failed\nAuthorization: Bearer fixture-auth\nfixture-gateway".into(),
            findings: "Upstream rejected the turn\nfixture-relay\nCookie: fixture-session".into(),
            task_ids: Vec::new(),
        };
        assert!(
            request("failure with fixture-gateway")
                .prepare(Value::Null, &private)
                .is_err()
        );
        let report = request("Tool call failed").prepare(
            json!({
                "requests":[{"error":"quota exhausted\nfixture-gateway\napi_key=fixture-key"},
                            {"error":"https://example.org/log?signature=fixture-query"}]
            }),
            &private,
        )?;
        assert!(report.body.contains("Tool call failed"));
        assert!(report.document.contains("quota exhausted"));
        for field in [report.title, report.body, report.document] {
            assert!(!field.contains("fixture-"));
        }
        Ok(())
    }
}
