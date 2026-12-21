use liftgate_route_graph::TraceStep;
use serde_json::{Value,json,from_value,to_value};
fn ser(mut v:Value)->Option<Value>{let t=from_value::<TraceStep>(v.take()).ok()?;to_value(t).ok()}
fn cases(i:u8)->bool{
 let mut a=json!({"step":"spill","instance":"团队","event":{"kind":"tool_result","reason":"byte_limit","storage":"created","original_bytes":1500,"inline_bytes":457}});
 match i{
 0=>ser(a.clone())==Some(a),
 1=>{a["occurrences"]=json!(u64::MAX);ser(a.clone())==Some(a)},
 2=>{a["occurrences"]=Value::Null;let v=ser(a).unwrap();v.get("occurrences").is_none()},
 3=>{a["path"]=json!("file");a["event"]["input"]=json!("omit");a["event"]["kind"]=json!("other_kind");let v=ser(a).unwrap();v["event"]["kind"]=="unknown"&&v.get("path").is_none()&&v["event"].get("input").is_none()},
 4=>{a["occurrences"]=json!(-1);let b=ser(a.clone()).is_none();a["occurrences"]=json!(1);a["event"]=json!({});b&&ser(a).is_none()},
 _=>{let t=json!({"step":"unknown_model","model":"a","rejected":true});ser(t.clone())==Some(t)}
 }
}
