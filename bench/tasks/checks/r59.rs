use liftgate_harness::yaml_edit::{yaml_quote_scalar as quote,unquote_yaml_scalar as unquote};
fn quoted(v:&str)->bool{quote(v)==format!("\"{v}\"")&&unquote(&quote(v))==v}
fn cases(i:usize)->bool{match i{
 0=>quoted("2026-05-20")&&quoted("1999-01-01")&&quoted("2020-99-41"),
 1=>quoted("0x1F")&&quoted("0Xabc123")&&quoted("0x000000000000000000000000000000000000000000000000000000000000000000ffff"),
 2=>["0o07","0O73","0b01","0B101"].iter().all(|v|quoted(v)),
 3=>["0x","0xq","0o89","0b12","0x7q","0b","0O"].iter().all(|s|quote(s)==*s),
 4=>["x-2025-01-01","2024-5-23","1024-ab-10","foo-bar","foo/abc.0"].iter().all(|s|quote(s)==*s),
 _=>["true","null","1.5","yes","周末","one two"].iter().all(|s|quoted(s))
}}
