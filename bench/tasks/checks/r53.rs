use liftgate_chat_completions::ChatRequest;
use serde_json::{Value,json};
fn parse(obj:Value)->Option<Option<u64>>{
 let mut req=json!({"model":"mock","messages":[{"role":"user","content":"hi"}]});
 req.as_object_mut()?.extend(obj.as_object()?.clone());
 Some(ChatRequest::parse(&serde_json::to_vec(&req).unwrap()).ok()?.request.max_output_tokens)
}
fn cases(i:usize)->bool{
 match i{
  0=>parse(json!({"max_completion_tokens":"456"}))==Some(Some(456)),
  1=>parse(json!({"max_tokens":"000014"}))==Some(Some(14)),
  2=>parse(json!({"max_tokens":u64::MAX.to_string()}))==Some(Some(u64::MAX))&&parse(json!({"max_tokens":"18446744073709551616"})).is_none(),
  3=>["","+1","-1","0","000","1e3","1.0"," 3","1 ","２"].iter().all(|x|parse(json!({"max_tokens":x})).is_none()),
  4=>parse(json!({"max_tokens":"2","max_completion_tokens":2})).is_none()&&parse(json!({"max_tokens":0})).is_none()&&parse(json!({"max_tokens":true})).is_none(),
  _=>parse(json!({"max_tokens":721}))==Some(Some(721))&&parse(json!({"max_completion_tokens":null}))==Some(None)&&parse(json!({}))==Some(None)
 }
}
