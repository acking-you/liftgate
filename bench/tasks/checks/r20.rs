use liftgate_assistant_inspection::{page,PAGE_BYTES};
fn cases(i:u8)->bool {
 let b=br#"{"x":[false, {"val": 123}],"a/b":{"~c":"yes"}}"#;
 match i{
 0=>{let x=page(b,"/x/1",0).unwrap();x["text"]==r#"{"val": 123}"#&&x["bytes"]==12&&x["offset"]==0&&x["path"]=="/x/1"&&x["next_offset"].is_null()},
 1=>page(b,"/a~1b/~0c",0).unwrap()["text"]==r#""yes""#&&page(b,"/x/0",1).unwrap()["text"]=="alse",
 2=>["x/1","/x/9","/missing","/x/a"].iter().all(|p|page(b,p,0).is_none())&&page(b,"/x/0",6).is_none(),
 3=>{let s=format!("{}好!", "a".repeat(PAGE_BYTES-1));let first=page(s.as_bytes(),"",0).unwrap();let n=first["next_offset"].as_u64().unwrap()as usize;n==PAGE_BYTES-1&&page(s.as_bytes(),"",n).unwrap()["text"]=="好!"&&page(s.as_bytes(),"",n+1).is_none()},
 4=>page(b,"",b.len()).unwrap()["text"]==""&&page(&[0xff],"",0).is_none()&&page(b,"",usize::MAX).is_none(),
 _=>{let a="k".repeat(512);let body=format!("{{\"{a}\":true}}");page(body.as_bytes(),&format!("/{a}"),0).is_none()}
 }
}
