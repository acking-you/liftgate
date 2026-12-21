use liftgate_display_format::{format_relative_ms as r,format_elapsed_ms as e,format_utc_hms as u};
fn cases(i:u8)->bool{
 match i{
  0=>e(713,7213)=="6s ago"&&e(1,60001)=="1m ago",
  1=>r(0,23_000)=="—"&&e(0,23_000)=="23s ago"&&r(87,0)=="just now",
  2=>e(0,4999)=="just now"&&e(0,5000)=="5s ago"&&r(11,60010)=="59s ago",
  3=>e(500,3600499)=="59m ago"&&e(500,3600500)=="1h ago"&&r(1,86400000)=="23h ago"&&r(1,86400001)=="1d ago",
  4=>u(0)=="00:00:00Z"&&u(86400000+3723456)=="01:02:03Z"&&u(86399999)=="23:59:59Z",
  _=>e(u64::MAX,0)=="just now"&&e(0,u64::MAX)==format!("{}d ago",u64::MAX/86400000)
 }
}
