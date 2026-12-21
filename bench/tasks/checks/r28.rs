use liftgate_tool_failures::{reports_script_failure as s,reports_wire_prefixed_nested_call as w,reports_apply_patch_failure as a};
fn cases(i:u8)->bool{
 match i{
 0=>s("  Script failed: aborted")&&s("\nCode execution error: X")&&s("Wall time\nScript error: xx"),
 1=>!s("issue: Script failed")&&!s(&format!("{}\nScript error: x","测".repeat(211)))&&!s("Script completed"),
 2=>["is not a function","not found","Unknown tool","ToolCallError","AttributeError"].iter().all(|e|w(&format!("tools.mcp_lg_xyz() {e}"))),
 3=>!w("tools.mcp_lg_ok()")&&!w("tools.real is not a function")&&!w("Unknown tool"),
 4=>["apply_patch verification failed: xx","apply_patch failed:","Failed to parse patch text","Invalid patch: x","Exit code: 2\nFile test"].iter().all(|e|a(&format!(" \n{e}"))),
 _=>!a("Exit code: 0\nInvalid patch")&&!a("Exit code:\n001")&&!a("All good")&&!a("Message: Invalid patch")
 }
}
