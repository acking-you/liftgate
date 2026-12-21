use liftgate_xml_tools::{XmlIssue::*,Delivery::*,Recovery::{self,*}};
const CLEAN:Recovery=Truncated.recovery(Streaming{clean_eof:true,delivered:true,exposed:false});
fn cases(i:u8)->bool{
 let s=|clean_eof,delivered,exposed|Streaming{clean_eof,delivered,exposed};
 let b=|settled,corrected|ValidatedBatch{settled,corrected};
 let cases=[Truncated,Malformed,InvalidArguments,InvalidPatch,Unavailable,InvalidScript,Oversized];
 match i{
 0=>CLEAN==KeepDelivered&&InvalidArguments.recovery(b(true,false))==RequestCorrection,
 1=>cases.iter().skip(1).all(|a|a.recovery(s(true,true,false))==Abort),
 2=>[s(false,true,false),s(true,false,false),s(true,true,true),s(false,false,true)].iter().all(|t|Truncated.recovery(*t)==Abort),
 3=>cases.iter().all(|a|a.recovery(b(true,false))==RequestCorrection),
 4=>cases.iter().all(|a|a.recovery(b(true,true))==Abort&&a.recovery(b(false,true))==Abort),
 _=>cases.iter().all(|a|a.recovery(b(false,false))==Abort)
 }
}
