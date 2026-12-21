use liftgate_session_aliases::*;
use std::ffi::OsString;
type F=fn(&mut Vec<OsString>);
fn out(f:F,s:&[&str])->Vec<OsString>{let mut x=s.iter().map(OsString::from).collect();f(&mut x);x}
fn cases(i:usize)->bool{
 let fs:[F;4]=[rewrite_claude_session_aliases,rewrite_pi_session_aliases,rewrite_omp_session_aliases,rewrite_opencode_session_aliases];
 fs.iter().all(|&f|match i{
  0=>out(f,&["resume","--id=abc","-m","test"])==out(f,&["resume","abc","-m","test"]),
  1=>out(f,&["resume","--id","学习 2","--","x"])==out(f,&["resume","学习 2","--","x"]),
  2=>out(f,&["resume","--id=x=y"])==out(f,&["resume","x=y"]),
  3=>[vec!["resume","--id"],vec!["resume","--id="],vec!["resume","--id",""],vec!["resume","--id","-m","x"],vec!["resume","--id=-1"]].iter().all(|v|out(f,v)==*v),
  4=>out(f,&["continue","--id=2"])==["--continue","--id=2"]&&out(f,&["run","resume","--id=x"])==["run","resume","--id=x"],
  _=>out(f,&["resume","--last"])==["--continue"]&&out(f,&["resume","--help"])==["--help"]&&out(f,&["resume","x","--id=2"])[1..]==["x","--id=2"],
 })
}
