use liftgate_spill::SpillStore as S;
use liftgate_types::session_key::{TruncationSpillSink as _,SpillReaderName as Name};
trait Old{fn with_reader_name(self,n:Name)->Self;}
impl Old for S{fn with_reader_name(self,_:Name)->Self{self}}
fn cases(i:u8)->bool{
 let a=S::new(".").with_reader_name(Name::Local);
 let b=S::with_limits(".",4,99999);
 let page=|name:&str,q:Option<&str>|a.read_slice(name,1,0,400,q).unwrap();
 let local=|s:String|s.contains("call read_context_spill ")&&!s.contains("mcp_lg_read_context_spill");
 match i{
 0=>a.spill_reader()==Name::Local&&local(page("long-00.txt",None)),
 1=>local(page("long-00.txt",Some("MATCH"))),
 2=>local(page("rows-00.txt",None)),
 3=>local(a.read_slice("long-00.txt",1,400,400,None).unwrap()),
 4=>b.spill_reader()==Name::Qualified&&b.read_slice("rows-00.txt",1,0,400,None).unwrap().contains("call mcp_lg_read_context_spill "),
 _=>S::read_slice_from(std::io::Cursor::new("a".repeat(22000)),"line.txt",1,0,25,None).unwrap().contains("call mcp_lg_read_context_spill ")&&a.read_slice("bad..json",1,0,25,None).is_err()
 }
}
