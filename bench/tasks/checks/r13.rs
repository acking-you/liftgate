use liftgate_types::{model::*,canonical::ReasoningEffort::*,acp::AvailableModel,config::ModelId};
fn cases(i:u8)->bool{
 let all=["desk-low","desk-medium","desk-high","desk-xhigh"].map(|s|AvailableModel{model_id:s.into(),name:String::new()});
 let default=ModelId::try_new("desk-high").unwrap();
 let get=|v,e|resolve_model_id(v,Some(e),&all,&default).to_string();
 let pick=|base,eff,models:&[AvailableModel]|resolve_effort_family(base,Some(eff),models).unwrap().to_string();
 match i {
 0=>[Off,Minimal].into_iter().all(|e|get(Some("desk-high"),e)=="desk-low"&&get(Some("desk-xhigh"),e)=="desk-low"),
 1=>[Max,Persistent,Ultra].into_iter().all(|e|pick("desk",e,&all)=="desk-xhigh"&&get(None,e)=="desk-xhigh"),
 2=>get(Some("desk-low"),Ultra)=="desk-low"&&get(Some("desk-high"),Persistent)=="desk-high",
 3=>pick("desk-HIGH",Off,&all[1..])=="desk-medium"&&pick("desk",Ultra,&all[..3])=="desk-high"&&pick("desk-medium",Minimal,&all)=="desk-low",
 4=>split_known_effort_suffix("甲-xHiGH")==("甲",Some(XHigh))&&split_known_effort_suffix("a-max")==("a-max",None)&&strip_known_effort_suffix("-low")=="-low",
 _=>get(Some("desk-xhigh"),High)=="desk-high"&&get(Some("desk-xhigh"),Medium)=="desk-medium"&&resolve_effort_family("unrelated",Some(Off),&all).is_none()
 }
}
