use liftgate_media_retention::{count_media,retain_recent_media as keep};
use liftgate_types::canonical::{CanonicalMessage as M,CanonicalPart as P,CanonicalRole as R};
use std::borrow::Cow;
fn cases(i:u8)->bool{
 let img=|s:&str|P::ImageBase64{media_type:"image/png".into(),data:s.into(),declared_media_type:None};
 let input=vec![M{role:R::User,parts:vec![img("a"),P::Text("note".into()),img("bb")]},M{role:R::Assistant,parts:vec![img("ccc")]}];
 let (b,r)=keep(Cow::Borrowed(&input),2);let (a,ra)=keep(Cow::Owned(input.clone()),2);
 match i{
 0=>count_media(&b)==2&&b[0].parts[2]==img("bb")&&b[1].parts[0]==img("ccc"),
 1=>a==b&&ra==r&&matches!(&a[0].parts[0],P::Text(t)if t.contains("omitted")),
 2=>r.input==3&&r.removed==1&&r.retained()==2&&r.changed()&&r.removed_bytes==10,
 3=>matches!(keep(Cow::Borrowed(&input),3).0,Cow::Borrowed(_))&&!keep(Cow::Borrowed(&input),4).1.changed(),
 4=>{let (empty,r)=keep(Cow::Borrowed(&input),0);count_media(&empty)==0&&r.removed_bytes==33},
 _=>a[1].role==R::Assistant&&b[0].role==R::User&&b[0].parts[1]==P::Text("note".into())&&count_media(&input)==3
 }
}
