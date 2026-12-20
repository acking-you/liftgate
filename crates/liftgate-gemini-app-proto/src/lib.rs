//! Gemini App web protocol: `StreamGenerate` request builders, streamed reply
//! frame/event parsers, and account/error codes. No async runtime, HTTP client, or I/O.

#![forbid(unsafe_code)]

pub mod error;
pub mod request;
pub mod stream;

pub const DEFAULT_ENDPOINT: &str = "https://gemini.google.com";
pub const BOOTSTRAP_PATH: &str = "/app";
pub const GENERATE_PATH: &str =
    "/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate";
pub const BATCH_EXEC_PATH: &str = "/_/BardChatUi/data/batchexecute";
pub const RPC_GET_USER_STATUS: &str = "otAQ7b";
pub const HEADER_MODEL: &str = "x-goog-ext-525001261-jspb";
pub const HEADER_MODEL_FLAGS_A: &str = "x-goog-ext-73010989-jspb";
pub const HEADER_MODEL_FLAGS_B: &str = "x-goog-ext-73010990-jspb";
pub const HEADER_REQUEST_ID: &str = "x-goog-ext-525005358-jspb";

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::error::{AccountStatus, GeminiAppErrorCode};
    use crate::request::{
        Bootstrap, Conversation, GenerateRequest, ModelSelector, parse_bootstrap,
    };
    use crate::stream::{StreamEvent, StreamParser, parse_user_status};

    #[test]
    fn bootstrap_parses_four_fields_and_requires_token() {
        let html = r#"<script>window.WIZ_global_data = {"SNlM0e": "tok_123", "cfb2h": "boq_2025", "FdrFJe" : "sid_456", "TuX5cc":"en"};</script>"#;
        let parsed = parse_bootstrap(html).expect("bootstrap should parse");
        assert_eq!(
            parsed,
            Bootstrap {
                access_token: "tok_123".to_owned(),
                build_label: Some("boq_2025".to_owned()),
                session_id: Some("sid_456".to_owned()),
                language: Some("en".to_owned()),
            }
        );

        let missing_token = r#"{"cfb2h":"boq_2025","FdrFJe":"sid_456"}"#;
        assert_eq!(parse_bootstrap(missing_token), None);
    }

    #[test]
    fn inner_jspb_round_trips_slots() {
        let conv = Conversation::from_server(json!(["c_1", "r_1", "rc_1"]));
        let mut req = GenerateRequest::continuing("hello", "en", "REQ-UUID-1", &conv);
        req.extended_thinking = true;
        req.temporary = true;
        req.streaming = false;

        let parsed: Vec<Value> =
            serde_json::from_str(&req.inner_jspb()).expect("inner_jspb should be valid JSON");
        assert_eq!(parsed.len(), 81);
        assert_eq!(parsed[0], json!(["hello", 0, null, null, null, null, 0]));
        assert_eq!(parsed[1], json!(["en"]));
        assert_eq!(parsed[2], conv.metadata);
        assert_eq!(parsed[6], json!([1]));
        assert_eq!(parsed[7], Value::Null);
        assert_eq!(parsed[10], json!(1));
        assert_eq!(parsed[11], json!(0));
        assert_eq!(parsed[17], json!([[0]]));
        assert_eq!(parsed[18], json!(0));
        assert_eq!(parsed[27], json!(1));
        assert_eq!(parsed[30], json!([4]));
        assert_eq!(parsed[41], json!([1]));
        assert_eq!(parsed[45], json!(1));
        assert_eq!(parsed[53], json!(0));
        assert_eq!(parsed[59], json!("REQ-UUID-1"));
        assert_eq!(parsed[61], json!([]));
        assert_eq!(parsed[68], json!(1));
        assert_eq!(parsed[79], json!(1));
        assert_eq!(parsed[80], json!(2));
    }

    #[test]
    fn form_body_and_query_encode_correctly() {
        let req = GenerateRequest::new("hi", "en-US", "UUID-1");
        let full_boot = Bootstrap {
            access_token: "a+b/c=".to_owned(),
            build_label: Some("boq/1".to_owned()),
            session_id: Some("12345".to_owned()),
            language: Some("en".to_owned()),
        };
        assert_eq!(
            req.query(42, &full_boot),
            "hl=en-US&_reqid=42&rt=c&bl=boq%2F1&f.sid=12345"
        );

        let min_boot = Bootstrap {
            access_token: "tok".to_owned(),
            build_label: None,
            session_id: None,
            language: None,
        };
        assert_eq!(req.query(7, &min_boot), "hl=en-US&_reqid=7&rt=c");

        let body = req.form_body(&full_boot.access_token);
        let (at_part, freq_part) = body.split_once('&').expect("two form fields");
        assert_eq!(at_part, "at=a%2Bb%2Fc%3D");
        let freq_val = freq_part.strip_prefix("f.req=").expect("f.req prefix");
        let decoded = percent_encoding::percent_decode_str(freq_val)
            .decode_utf8()
            .expect("valid utf-8");
        let outer: Vec<Value> = serde_json::from_str(&decoded).expect("outer JSON");
        assert_eq!(outer[0], Value::Null);
        assert_eq!(outer[1], Value::String(req.inner_jspb()));
    }

    #[test]
    fn model_selector_header_value() {
        let sel = ModelSelector {
            model_id: "fbb127bbb056c959".to_owned(),
            capacity_tail: 4,
            model_number: 3,
        };
        assert_eq!(
            sel.header_value(false, "CLIENT-UUID"),
            r#"[1,null,null,null,"fbb127bbb056c959",null,null,0,[4,5,6,8],null,null,4,null,null,3,1,"CLIENT-UUID"]"#
        );
        assert_eq!(
            sel.header_value(true, "CLIENT-UUID"),
            r#"[1,null,null,null,"fbb127bbb056c959",null,null,0,[4,5,6,8],null,null,4,null,null,3,2,"CLIENT-UUID"]"#
        );
    }

    fn make_frame(parts: &Value) -> String {
        let json = serde_json::to_string(parts).expect("serialize frame");
        let utf16_len: usize = json
            .chars()
            .map(|c| if (c as u32) > 0xFFFF { 2 } else { 1 })
            .sum::<usize>()
            + 2;
        format!("{utf16_len}\n\n{json}\n")
    }

    #[test]
    fn stream_parser_handles_utf16_frames_and_chunks() {
        let inner1 = serde_json::to_string(&json!([
            null,
            ["c_1", "r_1"],
            null,
            null,
            [["rc_1", ["Hel😀"]]]
        ]))
        .unwrap();
        let inner2 = serde_json::to_string(&json!([
            null,
            null,
            null,
            null,
            [["rc_1", ["Hel😀lo"], null, null, null, null, null, null, [2]]]
        ]))
        .unwrap();

        let frame1 = make_frame(&json!([["wrb.fr", null, inner1]]));
        let frame2 = make_frame(&json!([["wrb.fr", null, inner2]]));
        let full_stream = format!("{}{frame1}{frame2}", ")]}'\n");

        let mut parser = StreamParser::new();
        let mut events = Vec::new();
        // Feed in odd char-boundary chunks.
        let mut idx = 0;
        let step_sizes = [3, 5, 7, 4, 11, 6, 9];
        let mut step_i = 0;
        while idx < full_stream.len() {
            let mut end = (idx + step_sizes[step_i % step_sizes.len()]).min(full_stream.len());
            while !full_stream.is_char_boundary(end) {
                end += 1;
            }
            events.extend(parser.feed(&full_stream[idx..end]));
            idx = end;
            step_i += 1;
        }
        events.extend(parser.finish());

        let text: String = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::TextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hel😀lo");

        let convs: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, StreamEvent::Conversation { .. }))
            .collect();
        assert_eq!(
            convs,
            vec![&StreamEvent::Conversation {
                metadata: json!(["c_1", "r_1"]),
                rcid: "rc_1".to_owned(),
            }]
        );

        let mut saved_part = vec![serde_json::Value::Null; 26];
        saved_part[25] = json!("saved");
        let saved_frame = make_frame(&json!([[
            "wrb.fr",
            null,
            serde_json::to_string(&saved_part).unwrap()
        ]]));
        let mut saved_parser = StreamParser::new();
        let mut saved_events = saved_parser.feed(&format!("{}{saved_frame}", ")]}'\n"));
        saved_events.extend(saved_parser.finish());
        assert!(saved_events.contains(&StreamEvent::Conversation {
            metadata: json!([
                null, null, null, null, null, null, null, null, null, "saved"
            ]),
            rcid: String::new(),
        }));

        let mut conv = Conversation::new();
        conv.merge(&json!(["c_1", "r_1"]), "rc_1");
        conv.merge(
            &json!([
                null, null, null, null, null, null, null, null, null, "saved"
            ]),
            "",
        );
        assert_eq!(
            conv.metadata,
            json!([
                "c_1", "r_1", "rc_1", null, null, null, null, null, null, "saved"
            ])
        );

        let completed_count = events
            .iter()
            .filter(|e| matches!(e, StreamEvent::Completed))
            .count();
        assert_eq!(completed_count, 1);
    }

    #[test]
    fn stream_parser_decodes_part_error_code() {
        let frame = make_frame(&json!([[
            "wrb.fr",
            null,
            null,
            null,
            null,
            [null, null, [[null, [1037]]]]
        ]]));
        let mut parser = StreamParser::new();
        let mut events = parser.feed(&format!("{}{frame}", ")]}'\n"));
        events.extend(parser.finish());
        assert_eq!(
            events,
            vec![StreamEvent::Error(GeminiAppErrorCode::UsageLimitExceeded)]
        );
    }

    #[test]
    fn parse_user_status_variants() {
        let rejected = vec![json!(["wrb.fr", "otAQ7b", null, null, null, [7]])];
        assert_eq!(
            parse_user_status(&rejected),
            Some(AccountStatus::Unauthenticated)
        );

        let available = vec![json!(["wrb.fr", "otAQ7b", r#"{"14": 1000}"#])];
        assert_eq!(
            parse_user_status(&available),
            Some(AccountStatus::Available)
        );

        let available_null = vec![json!([
            "wrb.fr",
            "otAQ7b",
            r#"[1,[false,null,false],false,null,null,null,false,null,null,null,null,null,false,false,null,[]]"#
        ])];
        assert_eq!(
            parse_user_status(&available_null),
            Some(AccountStatus::Available)
        );

        let unauth = vec![json!(["wrb.fr", "otAQ7b", r#"{"14": 1016}"#])];
        assert_eq!(
            parse_user_status(&unauth),
            Some(AccountStatus::Unauthenticated)
        );

        let other = vec![json!(["wrb.fr", "otherRpc", r#"{"14": 1000}"#])];
        assert_eq!(parse_user_status(&other), None);
    }
}
