use liftgate_proxy_env::{extract_url_host as host,merge_endpoint_no_proxy as combine,merge_loopback_no_proxy as local};
fn cases(i:u8)->bool{
 match i{
 0=>host("https://example.invalid/path/part")==Some("example.invalid")&&host("demo:8080")==Some("demo"),
 1=>host("http://[2001:db8::1]:30/api")==Some("2001:db8::1")&&host("2001:db8::7")==Some("2001:db8::7"),
 2=>host("  ").is_none()&&host("[").is_none()&&host("https://[]:123").is_none()&&host(":80").is_none(),
 3=>local(Some(" a , LOCALHOST ,, ::1 "))=="a,LOCALHOST,::1,127.0.0.1",
 4=>combine(Some("EXAMPLE.invalid"),Some("https://example.invalid:123/test"))=="EXAMPLE.invalid,127.0.0.1,localhost,::1",
 _=>combine(None,Some("http://[2001:db8::1]"))=="127.0.0.1,localhost,::1,2001:db8::1,[2001:db8::1]"&&combine(None,None)==local(None)
 }
}
