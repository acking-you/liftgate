use liftgate_display_format::{format_bytes as size,format_transfer_rate as speed};
fn cases(i:usize)->bool{
 match i{
  0=>size(3u64<<39)=="1.50 TiB"&&speed(1099511627776.0)=="1.00 TiB/s",
  1=>size(1u64<<50)=="1.00 PiB"&&speed(1.25*2f64.powi(50))=="1.25 PiB/s",
  2=>size(3u64<<60)=="3.00 EiB"&&speed(2f64.powi(60))=="1.00 EiB/s",
  3=>size(u64::MAX)=="16.00 EiB"&&speed(2f64.powi(70))=="1024.00 EiB/s",
  4=>[f64::INFINITY,f64::NAN,-3.0,0.0].iter().all(|v|speed(*v)=="0 B/s") &&size(512)=="512 B",
  _=>size(2u64<<30)=="2.00 GiB"&&speed(1536.)=="1.5 KiB/s"&&size(1u64<<20)=="1.00 MiB"
 }
}
