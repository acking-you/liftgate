use liftgate_timing_wheel::TimingWheel;
use std::sync::{Arc,atomic::{AtomicUsize,Ordering}};
fn cases(i:u8)->bool {
 let mut w=TimingWheel::new(64,10).unwrap();
 let count=Arc::new(AtomicUsize::new(0)); let n=||count.load(Ordering::Relaxed);
 let f={let x=count.clone();move || {x.fetch_add(1,Ordering::Relaxed);}};
 match i{
 0=>{let h=w.after(2,f).unwrap();w.advance_to(11);if n()!=0{return false}w.advance_to(12);w.advance_to(50);n()==1&&h.upgrade().is_none()},
 1=>{let h=w.after(0,f).unwrap();w.advance_to(10);if n()!=0{return false}w.advance_to(11);!w.cancel(&h)&&n()==1},
 2=>{let h=w.after(4,f).unwrap();if !w.renew(1,&h)||!w.renew(70,&h){return false}w.advance_to(79);if n()!=0{return false}w.advance_to(80);n()==1},
 3=>{let h=w.after(3,f).unwrap();let mut v=TimingWheel::new(32,10).unwrap();!v.cancel(&h)&&!v.renew(8,&h)&&w.cancel(&h)&&!w.cancel(&h)&&!w.renew(1,&h)&&n()==0},
 4=>{let h=w.after(1,f).unwrap();let hold=h.upgrade().unwrap();w.advance_to(20);if n()!=0{return false}drop(hold);n()==1},
 _=>{let h=w.after(2,f).unwrap();let hold=h.upgrade().unwrap();drop(w);let gone=!hold.is_pending();drop(hold);gone&&n()==0}
 }
}
