use liftgate_acp_catalog::{Models,Model,effort_id};
use liftgate_types::canonical::ReasoningEffort::{High,Low,Medium};
use serde_json::json;
fn catalog()->Models{
 let mut x=Models::default();
 x.models.push(Model{id:"first".into(), display_name:None,max_input_tokens:None,default_context_window:None,supports_images:None,supports_reasoning:None,efforts:None});
 x.current=Some("first".into());x
}
fn cases(i:u8)->bool{
 let mut m=catalog();
 let f=json!({"update":{"configOptions":[{"id":"model","currentValue":"FIRST"},{"id":"thought_level","currentValue":"low","options":["low",{"id":"medium"},{"value":"high","default":true},"medium","unknown"]}]}});
 match i{
 0=>{let old=m.clone();!m.absorb_selected("second",&f)&&old==m},
 1=>effort_id(&json!({"configId":"thought_level"}))==Some("thought_level")&&effort_id(&json!({"id":"other","configId":"thought_level"})).is_none(),
 2=>effort_id(&json!({"category":"reasoning_effort"})).is_none()&&effort_id(&json!({"id":"reasoning_effort"}))==Some("reasoning_effort"),
 3=>m.absorb_selected("first",&f)&&m.get("FIRST").unwrap().efforts.as_ref().unwrap().first()==Some(&High),
 4=>{m.absorb_selected("first",&f);let a=m.get("first").unwrap().efforts.as_ref().unwrap();a.len()==3&&a.contains(&Medium)&&a.contains(&Low)},
 _=>{m.models[0].efforts=Some(vec![]);m.absorb_selected("first",&f)&&m.models[0].efforts==Some(vec![])}
 }
}
