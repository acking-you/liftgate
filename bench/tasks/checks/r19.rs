use liftgate_mcp_gateway::{decode,bridge_batch,DecodeError,Packet};
use std::num::NonZeroUsize;
fn cases(i:u8)->bool{
 let cap=NonZeroUsize::new(2).unwrap();
 match i {
 0=>matches!(decode(br#"[{"x":1},{"y":2}]"#,cap),Ok(Packet::Batch(v))if v.len()==2),
 1=>matches!(decode(b"[{}, \"x\", [5,7]]",cap),Err(DecodeError::TooManyMessages))&&matches!(decode(b"  [1,[1,2,3]]",cap),Ok(Packet::Batch(_))),
 2=>matches!(decode(b"[1,] ",cap),Err(DecodeError::InvalidJson(_)))&&matches!(decode(b"[null] []",cap),Err(DecodeError::InvalidJson(_))),
 3=>decode(br#"{"method":"tools/list"}"#,cap).unwrap().requests_tools()&&decode(br#"[{"method":"ping"},{"method":"tools/list"}]"#,cap).unwrap().requests_tools()&&!decode(b"[]",cap).unwrap().requests_tools(),
 4=>{let b=br#"[ { "path" : "hi" } , false]"#;let x=bridge_batch(b).unwrap();x.len()==2&&x[0].get()==r#"{ "path" : "hi" }"#&&x[0].get().as_ptr()==b[2..].as_ptr()&&x[1].get()=="false"},
 _=>{let msg=format!("[{}0]","0,".repeat(4095));let long=msg.replacen("[","[0,",1);bridge_batch(msg.as_bytes()).unwrap().len()==4096&&matches!(bridge_batch(long.as_bytes()),Err(DecodeError::TooManyMessages))}
 }
}
