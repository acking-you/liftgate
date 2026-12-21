use liftgate_provider_http::codecs::{build_gemini_thinking_config as cfg,gemini_reasoning_levels as levels};
use liftgate_types::canonical::ReasoningEffort::*;
use serde_json::json;
fn cases(i:u8)->bool{
 let b=|e|cfg("gemini-2.5-pro",Some(e)).unwrap()["thinkingBudget"].as_u64().unwrap();
 let l=|e|cfg("gemini-4-fast",Some(e)).unwrap()["thinkingLevel"].as_str().unwrap().to_owned();
 match i{
 0=>levels(" MODELS/Gemini-3-pro-preview  ")==["low","high"]&&levels("gemini-3.1-pro")==["low","medium","high"],
 1=>[Off,Minimal,Low].into_iter().all(|e|b(e)==2048&&l(e)=="LOW"),
 2=>[High,XHigh,Max,Ultra,Persistent].into_iter().all(|e|b(e)==24576&&l(e)=="HIGH"),
 3=>l(Medium)=="MEDIUM"&&b(Medium)==8192&&cfg("models/gemini-3-pro",Some(Medium)).unwrap()["thinkingLevel"]=="HIGH",
 4=>["gemini-2.0","gemini-3-image","gemini-4-tts","imagen-4","other","gemini-embedding"].into_iter().all(|m|levels(m).is_empty()&&cfg(m,Some(Medium)).is_none()),
 _=>["gemini-2.5","gemini-4","gemini-3-flash"].into_iter().all(|m|levels(m)==["low","medium","high"]&&cfg(m,None)==Some(json!({"includeThoughts":true})))
 }
}
