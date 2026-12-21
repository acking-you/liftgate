use liftgate_provider_activity::{Report,Phase,openai_web_report};
use serde_json::json;
fn cases(i:usize)->bool{
 let text=Some("保留".to_owned());
 match i{
  0=>["timeout","timed_out","timed-out"].iter().all(|v|Report::from_status(v,text.clone())==Report::Failed(text.clone())),
  1=>["DENIED"," expired "," AbOrTeD\n"].iter().all(|s|Report::from_status(s,None)==Report::Failed(None)),
  2=>[" OK ","Finished","done","completed"].iter().all(|s|Report::from_status(s,text.clone())==Report::Completed(text.clone())),
  3=>Report::from_status("pre_timeout",None)==Report::Pending&&Report::from_status("unrecognized",text.clone())==Report::Progress("保留".into()),
  4=>openai_web_report(&json!({"status":"Timed_Out","action":{"queries":["a","b"]}})).phase()==Phase::Failed,
  _=>openai_web_report(&json!({"status":"finished"})).phase()==Phase::Completed&&Report::from_status("cancelled",None)==Report::Failed(None)
 }
}
