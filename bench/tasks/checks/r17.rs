use liftgate_http_transport::error::{PlatformApiError as E,extract_api_error_message as msg};
fn cases(i:u8)->bool{
 let ctx=r#"[{"error":{"code":"context_length_exceeded","message":"  too much  "}}]"#;
 let code=r#"{"error":{"code":"insufficient_quota","message":" none "}}"#;
 let context=|e:E,want:&str|format!("{e:?}").starts_with("ContextLengthExceeded {")&&e.to_string().contains(want);
 let get=|s,b|E::from_http_status(s,Some(50),b);
 match i{
 0=>context(get(400,ctx),"too much")&&!get(408,ctx).is_retryable(),
 1=>matches!(get(429,code),E::QuotaExhausted{status:429,message}if message=="none")&&!get(429,code).is_retryable(),
 2=>matches!(get(429,"insufficient_quota"),E::RateLimited{retry_after_ms:Some(50),..})&&matches!(get(529,code),E::RateLimited{retry_after_ms:Some(50),..}),
 3=>context(get(422,r#"{"code":"context_length_exceeded","message":"why"}"#),"why")&&matches!(get(400,"context_length_exceeded"),E::InvalidRequest{..}),
 4=>matches!(get(403,ctx),E::AuthenticationFailed{..})&&matches!(get(404,ctx),E::NotFound{..})&&get(502,ctx).is_retryable(),
 _=>msg(" ")=="empty upstream error body"&&msg(&"样".repeat(800))=="样".repeat(600)+"..."&&msg(r#"{"error":{"message":" "},"message":" good "}"#)=="good"
 }
}
