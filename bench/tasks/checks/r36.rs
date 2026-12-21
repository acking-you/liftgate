use liftgate_scheduler::{Policy as P,Config,Edit};
fn cases(i:u8)->bool{
 let group=P::every(100,5);let task=P::every(80,30);
 let cfg=Config::new([("g".into(),group)].into());
 let edit=|id:&str,policy|Edit::Task{id:id.to_owned(),policy};
 let c=cfg.edited(edit("t",task)).unwrap();
 match i{
 0=>c.policy("t","g")==Some(task)&&c.policy("u","g")==Some(group)&&cfg.policy("t","g")==Some(group),
 1=>c.edited(Edit::Reset{id:"t".into()})==Some(cfg.clone())&&cfg.edited(Edit::Reset{id:"t".into()}).is_none(),
 2=>cfg.edited(Edit::Group{id:"other".into(),policy:task}).is_none()&&cfg.edited(Edit::Group{id:"g".into(),policy:task}).unwrap().policy("t","g")==Some(task),
 3=>cfg.edited(edit("x",P::every(120,121))).is_none()&&cfg.edited(edit("x",P::every(120,120))).is_some(),
 4=>cfg.edited(edit("x",P::every(14,0))).is_none()&&cfg.edited(edit("x",P::every(15,0))).is_some()&&cfg.edited(edit("x",P::every(86400,3601))).is_none(),
 _=>cfg.edited(edit(&"a".repeat(257),task)).is_none()&&cfg.edited(edit(&"a".repeat(256),task)).is_some()&&cfg.edited(Edit::Wheel{tick_ms:5000,slots:32,concurrency:9}).is_none()
 }
}
