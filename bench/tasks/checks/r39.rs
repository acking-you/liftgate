use liftgate_package_manager::NodePackageManager::{Npm,Pnpm,Bun};
use std::path::PathBuf;
fn cases(i:u8)->bool{
 let path=|s:&str|Some(PathBuf::from(s));
 match i{
 0=>[Npm,Pnpm].iter().all(|m|m.parse_global_root_stdout("warning\n  /a b/node_modules \n\n")==path("/a b/node_modules")),
 1=>Bun.parse_global_root_stdout("bun 1.0\n /alpha dir node_modules (5)\n details")==path("/alpha dir/node_modules"),
 2=>Bun.parse_global_root_stdout("/bad node_modulesXYZ\n/right node_modules(1)")==path("/right/node_modules")&&Bun.parse_global_root_stdout("/bad node_modulesX").is_none(),
 3=>[Npm,Pnpm,Bun].iter().all(|m|m.parse_global_root_stdout("  \n\r\n").is_none())&&Bun.parse_global_root_stdout("/home/dir node_modules old node_modules")==path("/home/dir node_modules old/node_modules"),
 4=>Npm.probe_args()==["root","-g"]&&Pnpm.probe_args()==["root","-g"]&&Bun.probe_args()==["pm","ls","-g"],
 _=>Pnpm.install_args("demo@latest")==["add","-g","demo@latest"]&&[Npm,Bun].iter().all(|m|m.install_args("a")==["install","-g","a"])
 }
}
