use liftgate_tool_parser::IncrementalToolParser;
fn cases(i:u8)->bool{
 let mut p=IncrementalToolParser::new("T",true);
 match i {
  0=>p.preview_prefix("answer <agy_tool_call_T>hello")=="answer ",
  1=>p.preview_prefix("好</agy_tool_call_Z>hello<agy_tool_call")=="好"&&p.preview_prefix("A<agy_tool_call_wrong")=="A",
  2=>p.preview_prefix("话题<ag")=="话题"&&p.preview_prefix("text</agy_tool")=="text"&&p.preview_prefix("text<")=="text",
  3=>{let s=String::from("中文<other>!");let v=p.preview_prefix(&s);v==s&&v.as_ptr()==s.as_ptr()},
  4=>{let mut xs=Vec::new();p.feed_framed("Hello <agy_tool_c",&mut xs);p.preview_prefix("new text")==""},
  _=>{let mut xs=Vec::new();p.feed_framed("<agy_tool_call_T>",&mut xs);p.preview_prefix("hidden")==""}
 }
}
