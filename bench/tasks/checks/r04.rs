use liftgate_types::{openai::{CreateResponseRequest,normalize_responses_request},canonical::CanonicalPart};
use serde_json::{Value,json};
fn run(v:Value)->(usize,Vec<String>){
 let req:CreateResponseRequest=serde_json::from_value(json!({"model":"test","input":[{"role":"user","content":"question"},v]})).unwrap();
 let out=normalize_responses_request(&req).unwrap();
 let res=out.messages.into_iter().flat_map(|m|m.parts).filter_map(|v|if let CanonicalPart::Text(s)=v{Some(s)}else{None}).collect();
 (out.trailing_agent_messages,res)
}
fn text(v:Value,want:&str)->bool{let (n,v)=run(v);n==1&&v.last().is_some_and(|s|s==want)}
fn cases(i:u8)->bool{
 match i{
 0=>text(json!({"type":"agent_message","author":"/child","recipient":"/parent","content":"sent"}),"<agent_message author=\"/child\" recipient=\"/parent\">\nsent\n</agent_message>"),
 1=>text(json!({"type":"agent_message","author":"a&<\"","content":"  hi  "}),"<agent_message author=\"a&amp;&lt;&quot;\">\n  hi  \n</agent_message>"),
 2=>text(json!({"type":"agent_message","content":[{"type":"input_text","text":"first"},{"type":"text","text":"  "},{"type":"input_text","text":"二"}]}),"<agent_message>\nfirst\n二\n</agent_message>"),
 3=>text(json!({"type":"agent_message","content":[{"type":"input_text","text":"foo"},{"type":"encrypted_content"},{"type":"input_text","text":"bar"}]}),"<agent_message>\n[Encrypted agent message unavailable.]\n</agent_message>"),
 4=>run(json!({"type":"agent_message","content":"  "})).0==0&&run(json!({"type":"agent_message","recipient":"x"})).0==0,
 _=>run(json!({"role":"user","content":"<agent_message>x</agent_message>"})).0==0&&text(json!({"type":"agent_message","recipient":"solo","content":"hello"}),"<agent_message recipient=\"solo\">\nhello\n</agent_message>")
 }
}
