use liftgate_pi_catalog::{PiRpcModelDescriptor as M,routable_models_ranked,routable_models,select_pi_rpc_model};
fn parse(fields:&str)->M{serde_json::from_str(&format!(r#"{{"id":"x","provider":"q",{fields}}}"#)).unwrap()}
fn cases(i:u8)->bool{
 match i{
 0=>{let m=parse(r#""reasoning":true,"thinking":{"efforts":["max","low"],"defaultLevel":"max"}"#);m.default_level()==Some("max")&&m.supports_level("max")&&!m.supports_level("medium")},
 1=>{let m=parse(r#""reasoning":true,"thinking":["special"],"thinkingLevelMap":{"special":null,"low":"fast"}"#);m.supports_level("special")&&!m.supports_level("low")&&m.default_level().is_none()},
 2=>{let m=parse(r#""reasoning":true,"thinkingLevelMap":{"high":null,"max":"extra"}"#);m.supports_level("off")&&m.supports_level("max")&&!m.supports_level("high")&&!m.supports_level("ultra")},
 3=>{let m=parse(r#""contextWindow":null,"maxTokens":null,"thinking":["max"]"#);m.max_tokens==0&&m.context_window==0&&!m.supports_level("max")},
 4=>{let mut a=parse(r#""kind":"chat""#);a.provider=" AGY ".into();let v=vec![a,parse(r#""kind":"embedding""#)];select_pi_rpc_model("x",&v).is_none()&&select_pi_rpc_model("q/x",&v).is_none()&&routable_models(v.clone()).is_empty()&&routable_models_ranked(v,|_|0).is_empty()},
 _=>{let a=parse(r#""kind":"cHaT""#);let mut b=parse(r#""name":"ok""#);b.provider="z".into();let mut c=a.clone();c.id="a".into();let v=routable_models_ranked(vec![a,b,c],|s|usize::from(s!="z"));v.iter().map(|x|x.qualified_id()).collect::<Vec<_>>()==["z/x","q/a","q/x"]&&select_pi_rpc_model("x",&v).is_some_and(|x|x.provider=="z")}
 }
}
