use liftgate_live_conversations::{LiveHistory,LiveConversationStore};
use liftgate_types::{canonical::{CanonicalMessage as M,CanonicalPart as P,CanonicalRole},telemetry::CapturedFullPart as C};
fn cases(i:u8)->bool{
 let long="x".repeat(245);let mt=if i==3{&long[..]}else if i==1{"application/octet-stream"}else{"image/png"};
 let decl=match i{1=>Some("image/png".into()),2=>None,3=>Some("x".repeat(245).into_boxed_str()),_=>Some("image/jpg".into())};
 let raw=match i{4=>"data:!!!",5=>"",_=>"YWI="};
 let msg=M{role:CanonicalRole::User,parts:vec![P::ImageBase64{media_type:mt.into(),declared_media_type:decl.clone(),data:raw.into()};if i==3{935}else{1}]};
 let mut s=LiveConversationStore::new();s.begin("x",LiveHistory::from_messages(&[],&[msg]));let v=s.conversation("x",true).unwrap();let m=v.messages.unwrap();
 if i==3{return v.history_truncated&&m[0].parts.len()<935;}
 matches!(&m[0].parts[0],C::Image{media_type,declared_media_type,base64_bytes,data}if media_type==mt&&*declared_media_type==decl&&*base64_bytes==raw.len()&&data.as_deref()==if i==0||i==2{Some(raw)}else{None})
}
