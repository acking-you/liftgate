use liftgate_api_catalog::{openapi,openapi_with_auth as make};
use serde_json::{Value,json};
fn same(a:&Value,b:Value)->bool{a.as_array().is_some_and(|a|b.as_array().is_some_and(|b|a.len()==b.len()&&a.iter().all(|x|b.contains(x))&&b.iter().all(|x|a.contains(x))))}
fn cases(i:u8)->bool{
 let url=if i==0||i==2{"https://x"}else{"http://localhost"};
 let v=make("2.1",url,i==1||i==2||i==3);
 let s=&v["security"];let schemas=&v["components"]["securitySchemes"];
 match i{
 0=>same(s,json!([{"bearer":[]},{"webDevice":[]}]))&&schemas["webDevice"]["name"]=="__Host-lg_session"&&schemas["webDevice"]["in"]=="cookie",
 1=>same(s,json!([{"bearer":[]},{"apiKey":[]}]))&&schemas["apiKey"]["name"]=="x-api-key",
 2=>same(s,json!([{"bearer":[]},{"webDevice":[]}]))&&same(&v["paths"]["/api/host/terminal"]["post"]["security"],json!([{"bearer":[],"terminalGrant":[]},{"webDevice":[],"terminalGrant":[]}])),
 3=>same(&v["paths"]["/api/host/terminal/{terminal_id}"]["delete"]["security"],json!([{"bearer":[],"terminalGrant":[]},{"apiKey":[],"terminalGrant":[]}]))&&schemas["terminalGrant"]["name"]=="x-liftgate-terminal-key"&&schemas["terminalGrant"]["in"]=="header",
 4=>same(s,json!([{}]))&&same(&v["paths"]["/api/host/terminal/{terminal_id}/input"]["post"]["security"],json!([{"terminalGrant":[]}])),
 _=>openapi("2.1",url)==v&&v["info"]["version"]=="2.1"&&v["paths"].as_object().unwrap().len()>20&&v["paths"]["/healthz"]["get"].get("security").is_none(),
 }
}
