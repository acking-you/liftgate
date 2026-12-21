use liftgate_desktop_catalog::{ClaudeDesktopModelFamily as Family,ClaudeDesktopSlotPlan as Plan,CLAUDE_DESKTOP_EFFORT_SLOTS as S,slot_index};
fn cases(i:u8)->bool{
 let f=|slot:usize,id:&str|Family{slot_id:S[slot].into(),upstream_base_id:id.to_owned(),display_name:"display".into(),max_effort:None,anthropic_family_tier:None,context_window:1000};
 let mut p=Plan::from_families(&[f(0,"old"),f(2,"other")]);
 p.remember(&[f(0,"new"),f(1,"added")]);
 match i{
 0=>p.resolve(S[0])==Some("old")&&p.resolve(S[1])==Some("added"),
 1=>p.resolve(&format!("  {}[1M] ",S[2].to_uppercase()))==Some("other")&&slot_index("invalid").is_none(),
 2=>Plan::from_families(&[]).encode().is_none()&&Plan::decode(&p.encode().unwrap()).unwrap().resolve(S[1])==Some("added"),
 3=>Plan::decode("djEKMAlhCjAJYg").is_none()&&Plan::decode("djEKMDAJYQ").is_none(),
 4=>Plan::from_families(&[f(0,"with space")]).encode().is_none()&&Plan::decode("djEKMAlhIGI").is_none(),
 _=>Plan::decode("djIKMAlh").is_none()&&Plan::decode("djE").is_none()&&Plan::decode("invalid!").is_none()
 }
}
