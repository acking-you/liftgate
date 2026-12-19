use std::fmt::Write as _;

use super::XmlIssue;

/// The session supplies the nonce and the *visible* custom tools. Providers
/// keep their own catalog size budgets, workspace rules and result markers.
pub fn append_invocation_rules(out: &mut String, nonce: &str, has_custom: impl Fn(&str) -> bool) {
    let _ = writeln!(
        out,
        r#"Emit one block per client tool call. Batch independent reads or checks in one turn. Use exact names and strict JSON. Escape quotes, backslashes and newlines inside strings. Use no XML attributes or Markdown fences.
<agy_tool_call_{nonce}>
{{"name": "<exact_tool_name>", "arguments": {{ ... }}}}
</agy_tool_call_{nonce}>
For custom tools use "input" for a string. Keep prose before the first call and stop after the last closing tag. Never invent results or repeat identical rejected arguments."#
    );
    literal_forms(out, nonce, has_custom);
}

fn literal_forms(out: &mut String, nonce: &str, has_custom: impl Fn(&str) -> bool) {
    if has_custom("apply_patch") {
        let _ = writeln!(
            out,
            "For apply_patch use a complete literal V4A patch with precise context. Replace the placeholder with the file changes. Do not JSON-escape the patch.\n<agy_tool_call_{nonce}>\napply_patch\n*** Begin Patch\n...\n*** End Patch\n</agy_tool_call_{nonce}>"
        );
    }
    if has_custom("exec") {
        let _ = writeln!(
            out,
            "For Code Mode exec put exec alone on the first line, then literal JavaScript. Keep the framing tags outside the script.\n<agy_tool_call_{nonce}>\nexec\ntext(ALL_TOOLS.length)\n</agy_tool_call_{nonce}>"
        );
    }
}

/// Only for a settled reply whose entire batch has been withheld.
#[must_use]
pub fn correction_prompt(
    nonce: &str,
    issue: XmlIssue,
    has_tools: bool,
    has_custom: impl Fn(&str) -> bool,
) -> String {
    if !has_tools {
        return "<client_tool_error>No client tools are available and no calls ran. Answer in plain text without tool calls.</client_tool_error>".to_owned();
    }
    let mut text = format!(
        "<client_tool_error>The host received {}. No client calls in that reply ran. Retry one smaller call in a complete <agy_tool_call_{nonce}> block with a matching </agy_tool_call_{nonce}>, or give the final answer as plain text. Use strict JSON except for the literal forms below. Do not repeat earlier successful operations.\n",
        issue.reason()
    );
    literal_forms(&mut text, nonce, has_custom);
    text.push_str("</client_tool_error>");
    text
}
