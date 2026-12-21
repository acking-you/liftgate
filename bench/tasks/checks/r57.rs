use liftgate_package_manager::NodePackageManager::{self as P,*};
use std::path::PathBuf;
fn root(p:P,s:&str,t:&str)->bool{p.parse_global_root_stdout(s)==Some(PathBuf::from(t))}
fn cases(i:usize)->bool{match i{
 0=>root(Npm,"\x1b[32m/应用 A/lib/node_modules\x1b[0m\n","/应用 A/lib/node_modules"),
 1=>root(Pnpm,"info\n/a/\x1b[1;38;5;22mb\x1b[m\n\x1b[0m\n","/a/b"),
 2=>root(Bun,"\x1b[90m/root/a b\x1b[0m \x1b[32mnode_modules\x1b[m (2)\n","/root/a b/node_modules"),
 3=>[Bun,Npm,Pnpm].iter().all(|p|p.parse_global_root_stdout("\n\x1b[0m \n\x1b[31m").is_none()),
 4=>root(Npm,"notice\n /x/y \r\n  \r\n","/x/y")&&root(Pnpm,"foo\n/bar","/bar"),
 _=>root(Bun,"/a node_modules (1)\n/b node_modules (4)","/a/node_modules")&&Bun.parse_global_root_stdout("not a root").is_none()
}}
