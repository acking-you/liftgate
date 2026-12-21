use liftgate_transfer_progress::SpeedTracker;
use std::time::{Instant,Duration};
fn rate(seq:&[(u64,u64)])->Vec<f64>{let s=Instant::now();let mut v=SpeedTracker::new(s);seq.iter().map(|&(t,b)|v.record(s+Duration::from_millis(t),b)).collect()}
fn eq(a:f64,b:f64)->bool{(a-b).abs()<0.001}
fn cases(i:usize)->bool{match i{
  0=>{let x=rate(&[(500,1000),(1000,200),(1500,500)]);x[1]==0.&&eq(x[2],600.)},
  1=>{let x=rate(&[(500,1000),(550,1700),(560,1400),(1060,1800)]);x[2]==0.&&eq(x[3],800.)},
  2=>{let x=rate(&[(800,500),(400,10),(1000,1000)]);x[1]==0.&&eq(x[2],1000.)},
  3=>{let x=rate(&[(500,1000),(700,300),(800,350)]);x[1]==0.&&eq(x[2],500.)},
  4=>{let x=rate(&[(500,1000),(700,200),(800,80),(1800,180)]);x[1]==0.&&x[2]==0.&&eq(x[3],100.)},
  _=>{let x=rate(&[(0,0),(500,600),(1000,1200),(2000,2400)]);x[0]==0.&&x[1..].iter().all(|&v|eq(v,1200.))}
}}
