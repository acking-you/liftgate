use liftgate_ts_sdk_compact::compact_dsh_ptc_ts_sdk as compact;
fn cases(i:u8)->bool{
 let record=" & Record<string, JsonValue>";
 let check=|q:&str|{let inner=format!("{q}保留{record}末尾{q}");let s=compact(&format!("type A = {inner} | B{record};"));s.contains(&inner)&&s.matches(record).count()==1};
 match i{
 0=>check("'"),
 1=>check("`"),
 2=>check("\""),
 3=>{let x=r#""a\" & Record<string, JsonValue> // /* b */ 终""#;compact(&format!("type A = {x};")).contains(x)},
 4=>{let s=compact("/** ignore */ type User = { /** Script-body hooks:  Run actions */ value: string; };");s.contains("Script-body hooks: Run actions")&&!s.contains("ignore")},
 _=>{let x=compact("type Z = X & Record<string, JsonValue>; // skip this\n type A = string;");x.contains("type Z = X;")&&x.contains("type A = string;")&&!x.contains("skip")}
 }
}
