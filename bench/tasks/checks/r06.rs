use liftgate_tool_parser::{IncrementalToolParser as P,ParsedStreamItem as I};
fn cases(i:u8)->bool{
 let mut p=P::new("bench",true);let mut v=vec![];p.feed(&p.open_tag().to_owned(),&mut v);
 let started=|v:&[I]|v.iter().filter(|e|matches!(e,I::ToolCallStart{name,is_raw_input:true}if name=="exec")).count();
 let text=|v:&[I]|v.iter().filter_map(|e|if let I::ToolCallDelta(d)=e{Some(d.as_str())}else{None}).collect::<String>();
 let body="text(42);";let end=p.close_tag().to_owned();
 match i{
 0=>p.feed("exec\ntext(42);",&mut v),
 1=>{for piece in ["ex","e","c","\r","\n   ","\n\t"] {p.feed(piece,&mut v);if started(&v)>0{return false;}}p.feed(body,&mut v);},
 2=>{p.feed("exec\n  \x60\x60\x60js\ntext(42);\n\x60\x60\x60",&mut v);return started(&v)==0&&text(&v).is_empty();},
 3=>{p.feed("execute\ntext(42);",&mut v);return started(&v)==0&&text(&v).is_empty();},
 4=>{let script="// @exec: {}\ntext(42);";p.feed(script,&mut v);return started(&v)==1&&text(&v)==script;},
 _=>{for c in "exec\n    text(42);".chars(){p.feed(&c.to_string(),&mut v);}},
 }
 if started(&v)!=1||text(&v)!=body{return false;}
 for c in end.chars(){p.feed(&c.to_string(),&mut v);}
 started(&v)==1&&text(&v)==body&&v.iter().filter(|e|matches!(e,I::ToolCall(c)if c.name=="exec"&&c.is_raw_input&&c.arguments==body)).count()==1
}
