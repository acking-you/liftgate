use liftgate_prompt_compact::{extract_all_tag_blocks as b,extract_all_tag_inners as n,transform_tag_blocks as t};
fn cases(i:u8)->bool{
 let s="文<x>a</x>间<x>b</x>尾";let(o,c)=("<x>","</x>");
 match i{
 0=>b(s,o,c)==["<x>a</x>","<x>b</x>"]&&n(s,o,c)==["a","b"],
 1=>n("a<x><x>A</x><x>B</x></x><x></x>",o,c)==["<x>A</x><x>B</x>",""],
 2=>{let q=char::from(96);let fence=q.to_string().repeat(3);let ex=format!("{q}<x>bad</x>{q}\n{fence}rs\n<x>bad</x>\n{fence}\n<x>ok</x>");n(&ex,o,c)==["ok"]},
 3=>{let mut counter=0;let r=t(s,o,c,|a|{counter+=1;(a=="b").then(||a.to_uppercase())});counter==2&&r=="文间B尾"},
 4=>t("p<x>🙂</x>q<x>no",o,c,|_|None)=="pq<x>no"&&b(s,"",c).is_empty()&&n(s,o,"").is_empty(),
 _=>n(s,o,c)[0].as_ptr()==s["文<x>".len()..].as_ptr()&&t("no tags",o,c,|_|panic!())=="no tags"
 }
}
