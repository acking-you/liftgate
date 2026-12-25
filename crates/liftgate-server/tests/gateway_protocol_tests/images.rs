use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use liftgate_provider_agy_images::{AgyImages, hook::answer};
use liftgate_provider_instances::AgySessionFolder;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn images_and_mcp_share_the_selected_cli_without_accepting_paths_from_model_text()
-> Result<(), Box<dyn std::error::Error>> {
    let home = TestDir::new()?;
    let binary = home.0.join("fake-agy");
    // Opaque red next to transparent blue. The invisible color must not leak
    // into the visible edge when the API resizes the provider's output.
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAADUlEQVR4nGP4z8AARgAO+gL+9R5MqQAAAABJRU5ErkJggg==";
    std::fs::write(home.0.join("fixture.png"), STANDARD.decode(PNG)?)?;
    std::fs::write(
        &binary,
        r#"#!/bin/sh
set -eu
case "$*" in *private-prompt*|*--dangerously-skip-permissions*) exit 11 ;; esac
lacks=$(cat "$HOME/lacks" 2>/dev/null || true)
if test "$*" = --version; then
  test "$lacks" = hooks && echo 1.5.29 || echo 1.5.30; exit 0
fi
case "$*" in "acp --gemini-dir $HOME/agy-sessions/"*" --agent=liftgate --help") exit 0 ;; esac
# The folder without the user's own MCP servers, for each command that takes one.
case "$1" in "--gemini_dir=$HOME/agy-sessions/"*) ;; *) exit 14 ;; esac
if test "$2" = agents; then
  test "$lacks" = agents || printf 'liftgate\nliftgate-client\n'; exit 0
fi
case "$*" in *--no-server*--input-format*stream-json*--settings*strict*) ;; *) exit 12 ;; esac
IFS= read -r line
case "$line" in *private-prompt*) ;; *) exit 13 ;; esac
id=00433e5e-861c-47a3-94b1-0d4ebade3da8
case "$line" in
  *second-fails*)
    if test -f "$HOME/attempts"; then line=at-capacity; fi
    printf 'x' >>"$HOME/attempts" ;;
esac
# agy has to ask before it draws, and refuses what nobody answers.
grep 'generate_image|invoke_subagent' .agents/hooks.json | grep -q ' __agy-image-hook || cat deny.json"'
grep -q '"decision":"deny"' .agents/deny.json
case "$line" in
  *reference_1.png*) test -s reference_1.png; touch "$HOME/used-reference" ;;
  *at-capacity*) id=05433e5e-861c-47a3-94b1-0d4ebade3da8 ;;
  *unsafe*) id=03433e5e-861c-47a3-94b1-0d4ebade3da8 ;;
esac
dir="$HOME/.gemini/antigravity-cli/brain/$id"
mkdir -p "$dir"
case "$line" in
  *at-capacity*)
    cp "$HOME/fixture.png" "$dir/earlier-attempt.png"
    printf '{"event":"init","conversation_id":"%s"}\n' "$id"
    printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","response":"503 UNAVAILABLE: No capacity available for model private-detail"}}\n' "$id"
    exit 0 ;;
  *unsafe*) ln -s "$HOME/fixture.png" "$dir/link.png" ;;
  *) cp "$HOME/fixture.png" "$dir/real.png" ;;
esac
printf '{"event":"init","conversation_id":"%s"}\n' "$id"
printf '{"event":"result","result":{"conversation_id":"%s","status":"SUCCESS","usage":{"total_tokens":7},"response":"%s/fixture.png"}}\n' "$id" "$HOME"
"#,
    )?;
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))?;
    // What it asks: the model may use this request's pictures and the agent that draws.
    let workspace = home.0.join("workspace");
    let hooks = workspace.join(".agents");
    let brain = home.0.join("data/brain");
    let [main, painter] = [(); 2].map(|()| uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&hooks)?;
    std::fs::create_dir_all(brain.join(&main))?;
    let [reference, first_try, private] = [
        workspace.join("reference_1.png"),
        brain.join(&main).join("icon.png"),
        home.0.join("private.png"),
    ];
    for picture in [&reference, &first_try, &private] {
        std::fs::write(picture, "")?;
    }
    let allows = |tool: &str, args: Value| {
        let call = json!({
            "artifactDirectoryPath":brain.join(&painter), "conversationId":painter,
            "rootConversationId":main, "toolCall":{"name":tool,"args":args}
        });
        answer(call.to_string().as_bytes(), &hooks) == json!({})
    };
    assert!(allows("generate_image", json!({"Prompt":"An icon"})));
    let pictures = json!({"ImagePaths":[reference, "./reference_1.png", first_try]});
    assert!(allows("generate_image", pictures));
    for picture in [
        private,
        workspace.join("../private.png"),
        "../private.png".into(),
    ] {
        assert!(!allows("generate_image", json!({"ImagePaths":[picture]})));
    }
    // agy lets a call through when it cannot run the hook, so no shell may stumble over its name.
    let replaced = home.0.join("liftgate (deleted)");
    std::fs::write(&replaced, "")?;
    let agy = tokio::process::Command::new(&binary);
    let draws = AgyImages::prepare(agy, home.0.clone(), 1, vec![], &replaced);
    assert!(draws.is_err());
    let subagent = |name: &str| allows("invoke_subagent", json!({"TypeName":name}));
    assert!(subagent("image-generator") && !subagent("browser"));

    let generate = |prompt: &str, pre_text_templates| MockScript::McpInteractive {
        steps: vec![McpMockStep::CallTool {
            usage_used: 128,
            thoughts: vec![],
            pre_text_templates,
            mcp_name: "liftgate_hosted_image".to_owned(),
            arguments: json!({"prompt":prompt}),
            expect_reply_substrings: vec![],
        }],
        cancelled_usage: AcpUsage::default(),
    };
    let mut backend = MockAcpBackend::new(vec![
        generate("private-prompt", vec![]),
        generate("private-prompt", vec![]),
        generate("private-prompt", vec![]),
        generate("at-capacity private-prompt", vec![]),
        generate(
            "at-capacity private-prompt",
            vec!["Drawing the icon.".into()],
        ),
    ]);
    backend.launch = Some(liftgate_server::acp_client::AgyLaunch {
        binary,
        proxy: None,
        home: Some(home.0.clone()),
        folder: Some(AgySessionFolder::new(
            &home.0,
            home.0.join(".gemini/antigravity-cli"),
        )),
    });
    let backend = Arc::new(backend);
    let mut state = mcp_protocol::test_state_with_mcp(Arc::clone(&backend), 30, None).await;
    state.config.api_key = Some(Arc::from("test-key"));
    let pool = state.pool.clone();
    let app = build_router(state);
    let on_provider =
        |provider: &'static str, path: &'static str, key: &'static str, value: Value| {
            let app = app.clone();
            async move {
                let req = Request::post(path)
                    .header("host", "127.0.0.1:8787")
                    .header("authorization", key)
                    .header("x-liftgate-provider", provider)
                    .header("content-type", "application/json")
                    .body(Body::from(value.to_string()))
                    .unwrap();
                let response = app.oneshot(req).await.unwrap();
                let status = response.status();
                if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                    assert_eq!(
                        response
                            .headers()
                            .get("x-should-retry")
                            .and_then(|v| v.to_str().ok()),
                        Some("false")
                    );
                }
                let body = response.into_body().collect().await.unwrap().to_bytes();
                (status, body)
            }
        };
    let send = |path, key, value| on_provider("agy", path, key, value);
    let path = "/l/codex/test/p/agy/v1/images/generations";
    let key = "Bearer test-key";
    let basic = json!({"prompt":"private-prompt"});
    // The management bridge forwards discovery and batches instead of
    // converting them to a single Images request. Never use the default
    // account in place of a missing named provider.
    let (_, bytes) = on_provider(
        "missing",
        "/mcp",
        key,
        json!([
            {"jsonrpc":"2.0","id":1,"method":"tools/list"},
            {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"liftgate_generate_image","arguments":basic
            }},
            {"jsonrpc":"2.0","id":3,"method":"ping"}
        ]),
    )
    .await;
    let batch: Value = serde_json::from_slice(&bytes)?;
    let tools = batch[0]["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty() && !tools.iter().any(|t| t["name"] == "liftgate_generate_image"));
    assert!(batch[1]["error"].is_object());
    assert_eq!(batch[2]["result"], json!({}));
    assert_eq!(
        send(path, "Bearer invalid", basic.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    // An agy that does not find the gateway's agents would load the user's servers, and an older one
    // goes on with a call that a hook refuses.
    let lacks = home.0.join("lacks");
    for missing in ["agents", "hooks"] {
        std::fs::write(&lacks, missing)?;
        let (status, bytes) = send(path, key, basic.clone()).await;
        let refused = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
        assert!(refused.contains("lg agy update"), "{refused}");
    }
    std::fs::remove_file(lacks)?;
    for options in [
        json!({"size":"512x512", "aspect_ratio":"16:9"}),
        json!({"n":0}),
        json!({"output_format":"webp", "output_compression":101}),
        json!({"seed":42}),
        json!({"n":2,"image_size":"4K"}),
        json!({"reference_images":["file:///private.png"]}),
        json!({"output_format":"jpeg","background":"transparent"}),
    ] {
        let mut params = basic.clone();
        params
            .as_object_mut()
            .unwrap()
            .extend(options.as_object().unwrap().clone());
        assert_eq!(
            send(path, key, params).await.0,
            StatusCode::BAD_REQUEST,
            "{options}"
        );
    }
    assert!(!home.0.join(".gemini/antigravity-cli/brain").exists());
    let (status, bytes) = send(
        path,
        key,
        json!({
            "model":"gpt-image-2", "prompt":"private-prompt", "size":"128x64", "n":2,
            "reference_images":[PNG], "output_format":"webp", "output_compression":85
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let result: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(result["size"], "128x64");
    assert_eq!(result["usage"]["total_tokens"], 14);
    let data = result["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    for image in data {
        let decoded = STANDARD.decode(image["b64_json"].as_str().unwrap())?;
        assert_eq!(decoded.get(8..12), Some(b"WEBP".as_slice()));
    }

    let (status, bytes) = send(
        "/mcp",
        key,
        json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"liftgate_generate_image","arguments":basic
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mcp: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        mcp["result"]["content"][1]["mimeType"], "image/png",
        "{mcp}"
    );

    let (status, bytes) = send(
        path,
        key,
        json!({"prompt":"private-prompt", "stream":true, "output_format":"jpeg"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sse = std::str::from_utf8(&bytes)?;
    assert!(
        sse.contains("event: image_generation.completed") && sse.contains("/9j/"),
        "{sse}"
    );
    let (status, bytes) = send(
        path,
        key,
        json!({"prompt":"second-fails private-prompt", "n":3, "stream":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = mcp_protocol::parse_sse_events(&bytes);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, "image_generation.completed");
    assert_eq!(events[0].1["output_index"], 0);
    assert_eq!(events[0].1["usage"]["total_tokens"], 7);
    assert_eq!(events[1].0, "error");
    assert_eq!(events[1].1["code"], "image_model_at_capacity");
    assert_eq!(std::fs::read(home.0.join("attempts"))?, b"xx");

    std::fs::remove_file(home.0.join("used-reference"))?;
    let mut previous = Value::Null;
    for stream in [false, true] {
        let choice = if stream {
            json!("auto")
        } else {
            json!({"type":"image_generation"})
        };
        let (status, bytes) = send("/p/agy/v1/responses", key, json!({
            "input":"Draw an icon","model":"gemini-4-carbon-high", "store":!stream,"stream":stream,
            "tools":[{"type":"image_generation","size":"64x64",
                "fit":"stretch","background":"transparent"}],"tool_choice":choice,
        })).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let response: Value = if stream {
            let events = mcp_protocol::parse_sse_events(&bytes);
            let lifecycle: Vec<_> = events
                .iter()
                .map(|(name, _)| name.as_str())
                .filter(|name| name.contains("image_generation_call"))
                .collect();
            assert_eq!(
                lifecycle,
                [
                    "response.image_generation_call.in_progress",
                    "response.image_generation_call.generating",
                    "response.image_generation_call.completed"
                ]
            );
            assert!(!std::str::from_utf8(&bytes)?.contains("liftgate_hosted_image"));
            events.last().unwrap().1["response"].clone()
        } else {
            serde_json::from_slice(&bytes)?
        };
        assert_eq!(response["status"], "completed", "{response}");
        if !stream {
            previous = response["id"].clone();
        }
        assert_eq!(response["tools"][0]["size"], "64x64");
        let image = &response["output"][0];
        assert_eq!(image["type"], "image_generation_call", "{response}");
        assert_eq!(image["size"], "64x64");
        let bytes = STANDARD.decode(image["result"].as_str().unwrap())?;
        let pixels =
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?.into_rgba8();
        assert_eq!(pixels.dimensions(), (64, 64));
        let [red, green, blue, alpha] = pixels.get_pixel(32, 32).0;
        assert_eq!([red, green, blue], [255, 0, 0]);
        assert!((1..255).contains(&alpha));
        assert_eq!(pool.suspended_count(), 0);
    }
    let responses = "/p/agy/v1/responses";
    let mut edit = json!({
        "input":"Change the icon's color", "model":"gemini-4-carbon-high",
        "tools":[{"type":"image_generation","action":"edit"}],
        "tool_choice":{"type":"image_generation"}
    });
    assert_eq!(
        send(responses, key, edit.clone()).await.0,
        StatusCode::BAD_REQUEST
    );
    // A PNG signature without pixels must fail before consuming a planner
    // turn. The next valid edit must still receive the queued tool call.
    let mut invalid = edit.clone();
    invalid["input"] = json!([{"role":"user","content":[
        {"type":"input_text","text":"Change the icon's color"},
        {"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgo="}
    ]}]);
    let (status, bytes) = send(responses, key, invalid).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?["error"]["code"],
        "invalid_image_request"
    );
    edit["previous_response_id"] = previous;
    // The picture was all of the answer. The same question again is still a new one.
    edit["input"] = json!("Draw an icon");
    let (status, bytes) = send(responses, key, edit).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(home.0.join("used-reference").exists());
    let prompts = std::mem::take(&mut *backend.recorded_prompts.lock().unwrap());
    let prompt = &prompts.last().unwrap().text_joined;
    assert_eq!(prompt.matches("Draw an icon").count(), 2, "{prompt}");

    // A failed hosted image must not cause an SDK to replay the planner and generator.
    let mut failure = json!({
        "input":"Draw another icon","model":"gemini-4-carbon-high",
        "tools":[{"type":"image_generation"}],"tool_choice":{"type":"image_generation"}
    });
    let (status, bytes) = send(responses, key, failure.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?["error"]["code"],
        "image_model_at_capacity"
    );
    // A client may already be displaying a placeholder after the planner's
    // commentary. Finalize that exact item before failing the response.
    failure["stream"] = json!(true);
    let (status, bytes) = send(responses, key, failure).await;
    assert_eq!(status, StatusCode::OK);
    let events = mcp_protocol::parse_sse_events(&bytes);
    let [
        (added, start),
        (progress, _),
        (generating, active),
        (done, end),
        (failed, terminal),
    ] = events.last_chunk::<5>().unwrap();
    assert_eq!(added, "response.output_item.added");
    assert_eq!(progress, "response.image_generation_call.in_progress");
    assert_eq!(generating, "response.image_generation_call.generating");
    assert_eq!(done, "response.output_item.done");
    assert_eq!(failed, "response.failed");
    assert_eq!(start["output_index"], 1);
    assert_eq!(end["output_index"], start["output_index"]);
    assert_eq!(active["item_id"], start["item"]["id"]);
    assert_eq!(
        end["item"],
        json!({
            "type":"image_generation_call","id":active["item_id"],"status":"failed","result":null
        })
    );
    assert_eq!(terminal["response"]["output"][1], end["item"]);
    assert_eq!(
        terminal["response"]["error"]["code"],
        "image_model_at_capacity"
    );

    // Merely declaring a tool on an ordinary turn must never force a generation.
    let (status, bytes) = send(
        responses,
        key,
        json!({
            "input":"Say OK", "model":"gemini-4-carbon-high",
            "tools":[{"type":"image_generation"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(answer["output"][0]["content"][0]["text"], "OK");

    let (status, bytes) = send(path, key, json!({"prompt":"at-capacity private-prompt"})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let err: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(err["error"]["code"], "image_model_at_capacity");
    assert!(!std::str::from_utf8(&bytes)?.contains("private-detail"));
    let (status, bytes) = send(path, key, json!({"prompt":"unsafe private-prompt"})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let error = std::str::from_utf8(&bytes)?;
    assert!(!error.contains("private-prompt") && !error.contains("fixture.png"));
    Ok(())
}
