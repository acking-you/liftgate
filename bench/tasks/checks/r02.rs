use liftgate_acp_banners::{classify_upstream_error_text as detect,UpstreamBannerSignal as S,AcpBannerFilter as F};
fn kind(s:&str)->String{format!("{:?}",detect(s))}
fn policy(s:&str)->bool{kind(s)=="Some(ContentPolicyRejected)"}
fn cases(i:u8)->bool{
 match i {
  0=>policy("FLAG: PROHIBITED_CONTENT")&&policy("A RESPONSE attempt was Blocked by content safety filters"),
  1=>policy("the prompt could not be submitted. More: Prohibited Use Policy")&&policy("The Prompt contains Sensitive Words that violate guidelines")&&!policy("the prompt could not be submitted")&&!policy("Prohibited Use Policy"),
  2=>kind("PROHIBITED_CONTENT quota_exhausted")=="Some(QuotaExhausted)"&&kind("prompt is too long PROHIBITED_CONTENT")=="Some(ContextLengthExceeded)"&&policy("RESOURCE_EXHAUSTED PROHIBITED_CONTENT"),
  3=>{let mut f=F::new();for (sig,d) in [(S::FatalAgentError,"x"),(S::RateLimited,"a"),(S::ContextLengthExceeded,"b")]{f.record_external_signal(sig,d.into())}f.take_signal()==Some((S::RateLimited,"a".into()))&&f.take_signal().is_none()},
  4=>{let mut f=F::new();for (sig,d)in[(S::RateLimited,"a"),(S::QuotaExhausted,"b"),(S::QuotaExhausted,"c"),(S::FatalAgentError,"z")]{f.record_external_signal(sig,d.into())}f.take_signal()==Some((S::QuotaExhausted,"b".into()))},
  _=>{let mut f=F::new();let mut s=String::new();f.feed("Today ",&mut s);f.feed("was fine.\n",&mut s);f.finish(&mut s);s=="Today was fine.\n"&&f.take_signal().is_none()&&detect("  ").is_none()}
 }
}
