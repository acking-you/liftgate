use liftgate_codemode_js::{for_each_tool_call,normalize_code_mode_exec_js};
fn names(src:&str)->Vec<String>{let mut v=vec![];for_each_tool_call(src,|key|v.push(key.to_owned()));v}
fn cases(i:u8)->bool{
 match i {
  0=>names("tools.read(); await tools['a:b']?.(x);tools?.write({});")==["read","a:b","write"],
  1=>names("globalThis.tools?.[\"A.b-c\"](); other.tools.foo(); tools[variable](); const p=tools.name; tools.ok (1)")==["A.b-c","ok"],
  2=>names("'tools.x()'; /tools.y()/; //tools.z()\n/*tools.no()*/ tools.a(); tools.a()")==["a","a"],
  3=>names("const msg=\x60tools.a() \x24{tools.b(\x60\x24{tools.c()}\x60)}\x60; for (const o of xs)tools.next(o);")==["b","c","next"],
  4=>{let k="x".repeat(128);let src=format!("tools['']();tools['{k}']();tools['{k}x']();tools['x y'](); tools['mcp_lg_read']()");names(&src)==[k,"mcp_lg_read".into()]},
  _=>normalize_code_mode_exec_js("tools.mcp_lg_read(); tools.mcp_lg_search_client_tools()")=="tools.read(); tools.mcp_lg_search_client_tools()"&&names("tools.x;tools.y;// nothing").is_empty()
 }
}
