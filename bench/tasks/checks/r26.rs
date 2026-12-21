use liftgate_transfer_progress::{SpeedTracker,estimate_eta_secs as eta};
use std::time::{Instant,Duration};
fn cases(i:u8)->bool{
 let t=Instant::now();let ms=|m|t+Duration::from_millis(m);
 let mut r=SpeedTracker::new(t);
 match i{
 0=>r.record(ms(500),800)==1600.0&&eta(110,Some(511),200.0)==Some(3),
 1=>r.record(ms(8),99)==0.0&&r.record(ms(100),40)==400.0,
 2=>{r.record(ms(500),200);r.record(ms(1500),800);r.record(ms(2500),1200)==500.0},
 3=>{r.record(ms(300),200);r.record(ms(340),240);(r.record(ms(2500),1300)-500.0).abs()<1e-6&&r.record(ms(5000),10)==0.0},
 4=>eta(1,None,4.0).is_none()&&eta(1,Some(3),f64::NAN).is_none()&&eta(2,Some(3),0.7).is_none()&&eta(2,Some(3),f64::INFINITY).is_none(),
 _=>eta(88,Some(82),0.0)==Some(0)&&eta(0,Some(0),f64::NAN)==Some(0)&&eta(0,Some(u64::MAX),1.0)==Some(u64::MAX)
 }
}
