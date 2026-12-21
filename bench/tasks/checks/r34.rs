use liftgate_codex_models::{variant,resolve,display_name};
fn cases(i:u8)->bool{
 let a=["M-3-low","M-3-high","M-3-medium","M-4-xhigh"].map(String::from);
 match i{
 0=>resolve("m-3-low",Some("high"),&a)==Some("M-3-high"),
 1=>variant("m-3-XHIGH")==Some(("m-3","xhigh"))&&variant("-high").is_none()&&variant("m-3-very").is_none(),
 2=>resolve("M-3",Some("low"),&a[1..])==Some("M-3-medium")&&resolve("M-3",Some("medium"),&a[..2])==Some("M-3-high"),
 3=>resolve("M-3",None,&a)==Some("M-3-high")&&resolve("M-3",Some("xhigh"),&a)==Some("M-3-high")&&resolve("M-5",None,&a).is_none(),
 4=>display_name("Model 3 (extra high) · agy · east")=="Model 3 · agy · east"&&display_name("M-3-low · Local")=="M-3 · Local",
 _=>display_name("Name 2 (Preview) · Client")=="Name 2 (Preview) · Client"&&display_name("M-4")=="M-4"
 }
}
