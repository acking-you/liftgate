use liftgate_tool_failures::reports_command_launch_or_rejection as f;
use liftgate_types::telemetry::ToolCallErrorKind::{ToolError as T,SandboxRejected as R};
fn cases(i:u8)->bool{
 let m=r#"Tool "editor" requires approval but no interactive UI available."#;
 match i{
 0=>f(m)==Some(R)&&f("approval request failed")==Some(T),
 1=>f(" Error: Eval prelude \"probe\" requires approval but no interactive UI is available.\nUse a terminal.")==Some(R),
 2=>f("Tool \"read x\" has pending provider safety checks but no interactive UI is available.")==Some(R),
 3=>f(&format!("echo\n{m}")).is_none()&&f(&m.replace("editor","")).is_none()&&f(&m.replace("editor","a\rb")).is_none(),
 4=>f(" \napproval request failed \n")==Some(T)&&f("approval request failed again").is_none()&&f("doc: approval request failed").is_none(),
 _=>f("exec_command failed: rejected: sorry")==Some(R)&&f("shell_command failed: syntax")==Some(T)&&f("hello world").is_none(),
 }
}
