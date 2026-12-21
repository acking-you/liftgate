use liftgate_harness::codex::{classify_codex_invocation as identify,CodexInvocationKind::*};
fn cases(i:u8)->bool{
 let kind=|cmd:&str|identify(&cmd.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
 match i{
 0=>kind("-m demo -C project exec task")==ExecSession&&kind("e run")==ExecSession,
 1=>kind("exec -- --help")==ExecSession&&kind("-- exec")==InteractiveSession,
 2=>kind("exec help")==DirectPassthrough&&kind("-c test=1 e help")==DirectPassthrough&&kind("exec --help")==DirectPassthrough,
 3=>["generate-ts","daemon","proxy","help","generate-json-schema"].iter().all(|x|kind(&format!("app-server {x}"))==DirectPassthrough),
 4=>kind("--model test app-server --listen stdio://")==GatewayConfigOnly&&kind("app-server")==GatewayConfigOnly,
 _=>kind("agents")==AgentsView&&kind("update")==NativeUpdate&&kind("hello")==InteractiveSession&&kind("resume")==InteractiveSession
 }
}
