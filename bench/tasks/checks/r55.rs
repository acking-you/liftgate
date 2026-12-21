use liftgate_mcp_gateway::{decode,Packet,DecodeError,bridge_batch,bridge_error};
use std::num::NonZeroUsize;
use serde_json::Value;
fn cases(i:usize)->bool{
 let cap=NonZeroUsize::new(2).unwrap();
 let one="\u{feff}{\"method\":\"tools/list\",\"id\":\"z\"}".as_bytes();
 let multi="\u{feff} \n[ { \"id\" : 7, \"method\":\"list\" }, {\"method\":\"ping\"} ]".as_bytes();
 match i{
  0=>decode(one,cap).is_ok_and(|v|v.requests_tools())&&matches!(decode(multi,cap),Ok(Packet::Batch(b))if b.len()==2),
  1=>{let items=bridge_batch(multi).unwrap();items.len()==2&&items[0].get()==r#"{ "id" : 7, "method":"list" }"#&&multi.as_ptr_range().contains(&items[0].get().as_ptr())},
  2=>{let single:Value=serde_json::from_slice(&bridge_error(one,"oops").unwrap()).unwrap();let group:Value=serde_json::from_slice(&bridge_error(multi,"oops").unwrap()).unwrap();single["id"]=="z"&&group.as_array().unwrap().len()==1&&group[0]["id"]==7},
  3=>matches!(decode(b"\xef\xbb\xbf[1,2,3]",cap),Err(DecodeError::TooManyMessages)),
  4=>["\u{feff}\u{feff}[1]"," \u{feff}[1]","\u{feff}[1]x"].iter().all(|v|decode(v.as_bytes(),cap).is_err()&&bridge_batch(v.as_bytes()).is_err()),
  _=>matches!(decode(br#"{"plain":true}"#,cap),Ok(Packet::Single(v)) if v["plain"]==true)&&bridge_batch(b"[true]").unwrap()[0].get()=="true"
 }
}
