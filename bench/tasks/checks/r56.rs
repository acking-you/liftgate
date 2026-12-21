use liftgate_prompt_compact::extract_dsh_ptc_ts_fence as get;
const D:&str="declare const tools: {};";
fn cases(i:usize)->bool{
 let block=format!("~~~ts\n{D}\n~~~\n");
 match i{
 0=>get(&block)==Some((0,block.len(),D)),
 1=>{let s=format!("````ts\n{D}\n`````");get(&s)==Some((0,s.len(),D))},
 2=>{let s=format!("~~~~ts\n{D}\n~~~\nx\n~~~~");get(&s).unwrap().2==format!("{D}\n~~~\nx")},
 3=>{let prefix="汉字\n";let b=format!("  ~~~ts\r\n   {D}  \r\n ~~~\r\n");get(&format!("{prefix}{b}end"))==Some((prefix.len(),prefix.len()+b.len(),D))},
 4=>[format!("~~~\n{D}\n```"),format!("~~\n{D}\n~~"),format!("~~~~\n{D}\n~~~"),"~~~ts\nother\n~~~".to_string()].iter().all(|s|get(s).is_none()),
 _=>{let pre="```txt\nother\n```\n";let b=format!("```ts\n{D}\n```");get(&format!("{pre}{b}"))==Some((pre.len(),pre.len()+b.len(),D))}
 }
}
