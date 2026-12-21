use liftgate_usage_ledger::{UsageLedger,PriceBook};
use liftgate_types::pricing::{UsageTokens,Spend,HISTORY_BUCKET_MS as B};
use std::cell::Cell;
trait Fallback{
 fn spend_history(&self,p:&PriceBook,id:&str,f:u64,n:u64,t:impl Fn(&str)->bool)->impl Fn(u64,u64)->Spend;
}
impl Fallback for UsageLedger{
 fn spend_history(&self,p:&PriceBook,id:&str,_:u64,n:u64,t:impl Fn(&str)->bool)->impl Fn(u64,u64)->Spend{move |a,b|self.spend_between(p,id,(a,b),n,&t)}
}
fn cases(i:u8)->bool{
 let t=1_980_000*B;let now=t+B*3+B/2;
 let mut l=UsageLedger::load(None,t-B);let p=PriceBook::load(None);
 let token=UsageTokens{input:123456,output:321000,..Default::default()};
 for j in 0..=4{
  let at=t-B+j*B+10;
  for model in ["gemini-4-carbon","opaque","skip"]{l.record_with_provider("q",model,false,token,at);}
  l.record_with_provider("other","opaque",false,token,at);
 }
 let calls=Cell::new(0);
 let valid=|m:&str|m!="skip";
 let query=l.spend_history(&p,"q",t,now,|m|{calls.set(calls.get()+1);valid(m)});
 let matches=|a,b|{let x=query(a,b);let y=l.spend_between(&p,"q",(a,b),now,valid);(x.cost_usd-y.cost_usd).abs()<1e-8&&x.unpriced_calls==y.unpriced_calls};
 match i{
  0=>{let all=(0..50).all(|j|matches(t+j*9,now));all&&calls.get()<12&&query(t,now).cost_usd>0.0&&query(t,now).unpriced_calls==4},
  1=>matches(t+B/3,t+2*B+6)&&query(t+B/3,t+2*B+6).unpriced_calls==3,
  2=>matches(now-B/4,now)&&matches(now-5,now),
  3=>matches(t-B,t+B/3)&&matches(t+2*B,now+B),
  4=>matches(t,t)&&matches(now,t)&&matches(t+B,t+2*B)&&query(t+B,t+2*B).unpriced_calls==1,
  _=>{let q=l.spend_history(&p,"q",0,now,|_|false);let s=q(t,now);s.cost_usd==0.0&&s.unpriced_calls==0},
 }
}
