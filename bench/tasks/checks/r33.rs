use liftgate_provider_activity::{Report,openai_builtin,openai_web_report};
use serde_json::json;
fn cases(i:u8)->bool{
 let out=||Some("ok".to_owned());
 match i{
 0=>Report::from_status("streaming",out())==Report::Progress("ok".into())&&Report::from_status("unknown",None)==Report::Pending,
 1=>["cancelled"," CANCELED ","rejected","incomplete","ERROR"].iter().all(|s|Report::from_status(s,out())==Report::Failed(out())),
 2=>["done"," succeeded ","COMPLETED","Success"].iter().all(|s|Report::from_status(s,out())==Report::Completed(out())),
 3=>matches!(openai_web_report(&json!({"status":"completed","error":{"message":"test"}})),Report::Failed(_))&&matches!(openai_web_report(&json!({"status":"completed","error":null})),Report::Completed(_)),
 4=>openai_builtin(&json!({"type":"file_search_call"}),false).is_none()&&openai_builtin(&json!({"type":"code_interpreter_call","id":"a"}),false).unwrap().report==Report::Pending,
 _=>openai_builtin(&json!({"type":"function_call","id":"x"}),true).is_none()&&openai_builtin(&json!({"type":"custom_tool_call","id":"y"}),true).is_none()&&matches!(openai_builtin(&json!({"type":"image_generation_call","status":"completed"}),true).unwrap().report,Report::Completed(_))
 }
}
