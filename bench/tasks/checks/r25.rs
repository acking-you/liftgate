use liftgate_session_aliases::{rewrite_claude_session_aliases as cc,rewrite_omp_session_aliases as om,rewrite_pi_session_aliases as pi,rewrite_opencode_session_aliases as oc};
use std::ffi::OsString;
fn run(f:fn(&mut Vec<OsString>),s:&str)->String {let mut v=s.split_whitespace().map(OsString::from).collect();f(&mut v);v.join(std::ffi::OsStr::new(" ")).into_string().unwrap()}
fn cases(i:u8)->bool{
 match i {
 0=>run(cc,"resume --last -p")=="--continue -p"&&run(oc,"resume abc x")=="--session abc x",
 1=>run(pi,"resume --opt")=="--resume --opt"&&run(pi,"resume a")=="--session a"&&run(om,"resume a -t")=="--resume a -t",
 2=>run(cc,"fork id -p")=="--resume id --fork-session -p"&&run(cc,"fork --last")=="--continue --fork-session",
 3=>run(cc,"fork --flag")=="--resume --fork-session --flag"&&run(cc,"fork -h")=="-h"&&run(om,"continue --help")=="--help",
 4=>run(cc,"")==""&&run(oc,"run resume me")=="run resume me"&&run(om,"fork a")=="fork a",
 _=>run(pi,"continue --last p")=="--continue --last p"&&run(oc,"resume")=="--continue"&&run(om,"continue a")=="--continue a"
 }
}
