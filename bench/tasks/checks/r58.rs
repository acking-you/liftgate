use liftgate_tool_failures::{classify_client_tool_output as classify,looks_like_exception as crash};
use liftgate_types::telemetry::{ToolCallStatus as S,ToolCallErrorKind as K};
fn cases(i:usize)->bool{
 let panic="thread 'main' panicked at src/main.rs:12:3:";
 match i{
  0=>crash(panic)&&classify(panic,true,true)==(S::Error,Some(K::ScriptException)),
  1=>crash("debug\n   panicked at foo.rs:1:2")&&crash(" \tthread 'worker 2' panicked at src/lib.rs:5:1"),
  2=>crash("  panic: hi")&&crash("\nfatal error: something"),
  3=>["log: panic: example","we panicked at noon","thread 'foo' recovered","panic button","not fatal error: problem"].iter().all(|v|!crash(v)),
  4=>!crash(&format!("{}{}", "x\n".repeat(6),panic))&&!crash(&format!("{}\npanic: tail","中".repeat(800)))&&crash(&format!("{}{}", "x\n".repeat(5),panic)),
  _=>classify(panic,false,true)==(S::Ok,None)&&classify(panic,true,false)==(S::Error,Some(K::ToolError))&&crash("Uncaught TypeError: oh")
 }
}
