use liftgate_quota_ledger::{QuotaLedger,RETENTION_MS,Spend};
use liftgate_types::quota::QuotaSnapshot;
use serde_json::json;
use std::cell::RefCell;
fn cases(i:u8)->bool{
 let hour=3600000u64;let now=if i==4{200_000}else{RETENTION_MS*3};
 let before=if i==3{Some(hour*7)}else if i==1||i==4{None}else{Some(1)};
 let mut l=QuotaLedger::load(None,now);
 let raw=json!({"groups":[{"id":"a","label":"A","models":"Gemini","meters":[{"id":"a1","remaining":0.8,"window_mins":300},{"id":"a2","remaining":0.9,"window_mins":60}]},{"id":"b","label":"B","models":"Claude","meters":[{"id":"b1","remaining":0.5,"window_mins":5}]}]});
 let snapshot:QuotaSnapshot=serde_json::from_value(raw).unwrap();
 l.record("main",&snapshot,now);
 let seen=RefCell::new(Vec::<u64>::new());
 let out=l.estimate_with_history(if i==5{"absent"}else{"main"},now,before,|from,_|{seen.borrow_mut().push(from);|_,_|Spend::default()});
 let v=seen.into_inner();
 match i{
 0=>v.len()==2&&out.unwrap().provider_id=="main",
 1=>v==[now-RETENTION_MS,now-RETENTION_MS],
 2=>v==[now-5*hour,now-hour],
 3=>v==[now-hour*7,now-hour*7],
 4=>v==[0,0],
 _=>v.is_empty()&&out.is_none()&&l.estimate("main",now,hour,|_,_,_|Spend::default()).is_some()
 }
}
