use liftgate_types::quota::{QuotaMeterEstimate as Meter,QuotaEstimateReport as Report};
use serde_json::{json,Value,from_value,to_value};
fn conv(v:Value)->Value{to_value(from_value::<Meter>(v).unwrap()).unwrap()}
fn cases(i:u8)->bool{
 let mut base=json!({"group_id":"alpha","meter_id":"hour"});
 if i==0{
  base["lookback_ms"]=json!(393);base["mixed_intervals"]=json!(3);base["last_hour_unpriced_calls"]=json!(91);
  let v=conv(base);return v["lookback_ms"]==393&&v["mixed_intervals"]==3&&v["last_hour_unpriced_calls"]==91
 }
 match i{
  1=>{let v=conv(base);["lookback_ms","mixed_intervals","last_hour_unpriced_calls"].iter().all(|k|v[*k]==0)&&v.get("window_usd").is_none()},
  2=>{base["mixed_intervals"]=json!(4294967296u64);from_value::<Meter>(base).is_err()},
  3=>{base["last_hour_unpriced_calls"]=json!(u64::MAX);base["lookback_ms"]=json!(u64::MAX);base["unpriced_calls"]=json!(12);let v=conv(base);v["last_hour_unpriced_calls"]==u64::MAX&&v["lookback_ms"]==u64::MAX&&v["unpriced_calls"]==12},
  4=>{base["confidence"]=json!("future");base["mixed_intervals"]=json!(12);base["last_hour_usd"]=json!(2.75);let v=conv(base);v["confidence"]=="unknown"&&v["mixed_intervals"]==12&&v["last_hour_usd"]==2.75},
  _=>{let r=from_value::<Report>(json!({"lookback_ms":9})).unwrap();let v=to_value(r).unwrap();v["lookback_ms"]==9&&v.get("mixed_intervals").is_none()&&v.get("last_hour_unpriced_calls").is_none()&&from_value::<Meter>(json!({"group_id":"a","meter_id":"b","lookback_ms":-2})).is_err()}
 }
}
