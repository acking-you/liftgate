//! One interactive driver contract. The peer answers on the actual PTY,
//! loopback hook route and MCP HTTP requests. It needs no Claude installation.

use super::*;
use liftgate_server::mcp_bridge::LoopbackMcpServer;
use std::os::unix::fs::PermissionsExt;

const CLI: &str = include_str!("fixtures/claude_code.py");
const RESPONSES: &str = "/p/claude-code/v1/responses";

#[tokio::test]
async fn claude_tui_keeps_the_original_mcp_requests_and_delivers_text_before_calls() {
    let test = Fixture::start().await;
    test.subscription_menu().await;
    let completed = test.responses_with_tools().await;
    let quota = test.recovery(&completed).await;
    test.image_and_broken_cache().await;
    test.account_and_branches().await;
    test.serial_calls().await;
    test.failover().await;
    test.external_tool_history().await;
    test.messages_with_tools().await;
    test.large_history().await;
    test.medium_history().await;
    test.public_summaries().await;
    test.fork_isolation().await;
    // The real 429 also cools the instance for graph-based routing.
    test.exhausted_window(quota).await;
    test.exhausted_while_pasting().await;
}

fn body(input: Value, previous: &Value) -> Value {
    let mut v = json!({
        "model":"claude-sonnet-5-5","stream":false,
        "instructions":"sensitive instruction","input":input,
        "tools":[{"type":"function","name":"lookup","parameters":{
            "type":"object","properties":{"n":{"type":"integer"}},"required":["n"]
        }}]
    });
    if !previous.is_null() {
        v["previous_response_id"] = previous.clone();
    }
    v
}

struct Fixture {
    router: axum::Router,
    protected: axum::Router,
    telemetry: Arc<TelemetryHub>,
    mcp: Arc<LoopbackMcpServer>,
    cfg: ProviderRegistryConfig,
    tmp: tempfile::TempDir,
}

impl Fixture {
    async fn start() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("claude");
        std::fs::write(&exe, CLI).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        // The CLI owns the login. A reported profile mismatch and a shared or
        // redirected working directory are all rejected before a prompt.
        let wrong = tmp.path().join("wrong-profile");
        let install =
            liftgate_claude_tui::Installation::new(exe.clone(), Some(&wrong), None).unwrap();
        let setup = install.setup(true, "claude-sonnet-5-5").await.unwrap();
        assert_eq!(setup.cwd, wrong.join("work"));
        assert!(matches!(
            install.signed_in().await,
            Err(liftgate_claude_tui::Error::Isolation)
        ));
        std::fs::set_permissions(&setup.cwd, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(
            install.setup(true, "claude-sonnet-5-5").await,
            Err(liftgate_claude_tui::Error::Isolation)
        ));
        std::fs::remove_dir(&setup.cwd).unwrap();
        std::os::unix::fs::symlink(wrong.join("config"), &setup.cwd).unwrap();
        assert!(matches!(
            install.setup(true, "claude-sonnet-5-5").await,
            Err(liftgate_claude_tui::Error::Isolation)
        ));
        let mut cfg = ProviderRegistryConfig::default();
        let mut profile = ProviderProfileConfig::builtin(
            ProviderId::claude_code(),
            ProviderDriverKind::ClaudeCode,
        );
        profile.command = Some(exe);
        let mut plain = profile.clone();
        let older = tmp.path().join("older");
        std::fs::copy(profile.command.as_ref().unwrap(), &older).unwrap();
        plain.command = Some(older);
        // The ordinary session exercises the default. Only the REPL instance opts in.
        assert_eq!(plain.code_mode, Some(false));
        plain.verified_ms = Some(1);
        profile.code_mode = Some(true);
        plain.id = ProviderId::try_new("claude-plain").unwrap();
        cfg.upsert(plain);
        let mut logged_out = profile.clone();
        let invalid = tmp.path().join("signed-out");
        std::fs::copy(profile.command.as_ref().unwrap(), &invalid).unwrap();
        logged_out.command = Some(invalid);
        logged_out.id = ProviderId::try_new("claude-signed-out").unwrap();
        cfg.upsert(logged_out);
        cfg.upsert(profile);
        std::fs::write(
            tmp.path().join("providers.json"),
            serde_json::to_vec(&cfg).unwrap(),
        )
        .unwrap();
        let limits = GatewayLimits::default();
        let mcp = LoopbackMcpServer::bind(limits.max_body_bytes(), limits.channel_capacity())
            .await
            .unwrap();
        let registry =
            ProviderRuntimeRegistry::load_from_dir(tmp.path(), &ModelId::fallback_primary(), None)
                .unwrap();
        let mut state = state_with_mcp(registry, None, Some(Arc::clone(&mcp)));
        let telemetry = state.telemetry.clone();
        let router = build_router(state.clone());
        state.config.api_key = Some(Arc::from("fixture-only"));
        let protected = build_router(state);
        Self {
            router,
            protected,
            telemetry,
            mcp,
            cfg,
            tmp,
        }
    }

    fn failure(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("failed")).unwrap_or_default()
    }

    fn ledger(&self) -> std::path::PathBuf {
        self.tmp
            .path()
            .join("providers/claude-code/liftgate-claude-resume.json")
    }

    async fn subscription_menu(&self) {
        use liftgate_types::provider::{claude_code_models, claude_model_alias};
        let registry = self.telemetry.provider_registry();
        let id = ProviderId::claude_code();
        let plan = self.tmp.path().join("plan");
        let uri = "/p/claude-code/v1/models";
        let mut stale = self.cfg.get(&id).unwrap().clone();
        stale.default_model = ModelId::try_new("claude-fable-5-2").unwrap();
        stale.custom_models = claude_code_models(true, true);
        for models in [
            stale.effective_models(),
            stale.merged_models(Some(&claude_code_models(true, false))),
        ] {
            assert_eq!(models.len(), 3);
            assert!(models.iter().all(|m| !m.id.contains("fable")));
        }
        for alias in [
            "opus",
            "OPUS5.6",
            "claude-opus5.6",
            "Claude Opus 5.6",
            "claude-5-6-opus",
            "opus-56",
            "anthropic/claude-opus-5.6",
        ] {
            assert_eq!(claude_model_alias(alias, true), Some("claude-opus-5-6"));
        }
        assert_eq!(
            claude_model_alias("opus-5.5", true),
            Some("claude-opus-5-5")
        );
        assert_eq!(claude_model_alias("opus", false), Some("claude-opus-5-5"));
        assert_eq!(claude_model_alias("opus-5.60", true), None);
        let old = ProviderId::try_new("claude-plain").unwrap();
        registry
            .probe_provider(&old, &DummyAcpBackend)
            .await
            .unwrap();
        let old_models = registry.catalog_for(&old).unwrap();
        assert_eq!(old_models[0].id, "claude-opus-5-5");
        assert!(old_models.iter().all(|m| !m.id.ends_with("5-6")));
        for (tier, fable) in [("max", true), ("unknown", false), ("pro", false)] {
            std::fs::write(&plan, tier).unwrap();
            let report = registry
                .probe_provider(&id, &DummyAcpBackend)
                .await
                .unwrap();
            let size = if fable { 4 } else { 3 };
            assert_eq!(report.models_discovered, Some(size));
            let (status, menu) = api(&self.router, "GET", uri, None, None).await;
            assert_eq!(status, StatusCode::OK, "{menu}");
            let list = menu["data"].as_array().unwrap();
            let ids: Vec<_> = list.iter().filter_map(|item| item["id"].as_str()).collect();
            for name in ["claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5"] {
                assert!(ids.contains(&name), "{ids:?}");
            }
            assert_eq!(
                ids.iter().any(|name| name.contains("fable")),
                fable,
                "{ids:?}"
            );
        }
        for (path, payload) in [
            (
                RESPONSES,
                json!({"model":"fable","input":"test","stream":false}),
            ),
            (
                "/p/claude-code/v1/messages",
                json!({"model":"claude-fable-5-2","stream":false,"max_tokens":16,
                "messages":[{"role":"user","content":"test"}]}),
            ),
        ] {
            let (status, reply) = api(&self.router, "POST", path, None, Some(payload)).await;
            assert!(status.is_client_error(), "{status} {reply}");
            assert!(reply.to_string().contains("Fable"), "{reply}");
        }
        assert!(!self.tmp.path().join("selected-models").exists());
    }

    async fn responses_with_tools(&self) -> Value {
        let uri = RESPONSES;
        let (status, first) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(body(json!("!red\tblue"), &Value::Null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{first} {}", self.failure());
        assert_eq!(first["usage"]["output_tokens"], 2, "{first}");
        let output = first["output"].as_array().unwrap();
        let [intro, one, two] = &output[..] else {
            panic!("unexpected output {output:?}")
        };
        assert_eq!(intro["content"][0]["text"], "Checking.");
        assert_eq!(one["name"], "lookup");
        assert_eq!(two["name"], "lookup");
        assert_ne!(one["call_id"], two["call_id"]);
        let batch = || {
            [one, two].map(|call| {
                self.telemetry
                    .tool_call_detail(call["call_id"].as_str().unwrap())
                    .unwrap()
                    .record
            })
        };
        let waiting = batch();
        assert!(
            waiting
                .iter()
                .all(|r| r.status.as_str() == "pending" && r.client_wait.is_some())
        );
        assert_eq!(waiting[0].session_id, waiting[1].session_id);
        assert!(
            !waiting[0]
                .session_id
                .as_deref()
                .unwrap()
                .starts_with("stateful:")
        );
        let reply = |call: &Value| {
            let args: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
            json!({"type":"function_call_output","call_id":call["call_id"],"output":if args["n"]==1 {"31"} else {"47"}})
        };
        let resume = |input| body(input, &first["id"]);
        let (status, partial) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(resume(json!([reply(two)]))),
        )
        .await;
        assert!(status.is_client_error(), "{status} {partial}");
        assert_eq!(
            batch(),
            waiting,
            "a partial batch must not update the ledger"
        );
        let mut different_model = resume(json!([reply(one), reply(two)]));
        different_model["model"] = json!("claude-sonnet-4-6");
        let (status, _) = api(&self.router, "POST", uri, None, Some(different_model)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            batch(),
            waiting,
            "a rejected branch must not update the ledger"
        );
        // A provider edit elsewhere must leave these two in-flight tool
        // requests attached to the same CLI, with their original call IDs.
        let (status, _) = api(
            &self.router,
            "POST",
            "/api/admin/providers/reload",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        self.telemetry
            .provider_registry()
            .stateful_pool()
            .retire_idle(None);
        let (status, second) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(resume(json!([reply(two), reply(one)]))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{second} {}", self.failure());
        assert_eq!(second["output"][0]["content"][0]["text"], "78");
        let returned = batch();
        assert!(returned.iter().all(|r| r.status.as_str() == "ok"
            && r.result_task_id.is_some()
            && r.client_wait.unwrap().released_at_unix_ms.is_none()));
        assert_eq!(returned[0].result_task_id, returned[1].result_task_id);
        assert_eq!(second["usage"]["output_tokens"], 3, "{second}");
        let (status, third) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(body(json!("again"), &second["id"])),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{third} {}", self.failure());
        assert_eq!(third["output"][0]["content"][0]["text"], "done");
        assert_eq!(third["usage"]["output_tokens"], 9, "{third}");
        third["id"].clone()
    }

    async fn recovery(&self, previous: &Value) -> liftgate_provider_quota::LastGood {
        let uri = RESPONSES;
        let registry = self.telemetry.provider_registry();
        // A second pool with the same complete history shares the trusted cwd.
        // It must leave the first pool's live UUID and bookmark alone.
        registry.responses().flush().await;
        let other = ProviderRuntimeRegistry::load_from_dir(
            self.tmp.path(),
            &ModelId::fallback_primary(),
            None,
        )
        .unwrap();
        let (other_router, other_hub) =
            build_router_with_mcp(other, None, Some(Arc::clone(&self.mcp)));
        let (status, branch) = api(
            &other_router,
            "POST",
            uri,
            None,
            Some(body(json!("while occupied"), previous)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{branch} {}", self.failure());
        assert_eq!(branch["output"][0]["content"][0]["text"], "independent");
        other_hub.provider_registry().stateful_pool().evict_all();
        other_hub.provider_registry().responses().flush().await;
        assert_eq!(registry.stateful_pool().retire_idle(None), 1);

        // A different login may not replay stored history. A changed mode,
        // catalog or damaged index may replay it within the same login.
        let ledger = self.ledger();
        let saved = std::fs::read(&ledger).unwrap();
        let switched = self.tmp.path().join("switched");
        for reason in ["account", "tools", "mode", "broken index"] {
            let mut req = body(json!(format!("full replay {reason} changed")), previous);
            let config = self.tmp.path().join("providers.json");
            let mut alternate = self.cfg.clone();
            match reason {
                "account" => std::fs::write(&switched, []).unwrap(),
                "tools" => {
                    req["tools"][0]["parameters"]["properties"]["n"]["type"] = json!("number")
                }
                "mode" => {
                    alternate
                        .get_mut(&ProviderId::claude_code())
                        .unwrap()
                        .code_mode = Some(false)
                }
                _ => std::fs::write(&ledger, b"[").unwrap(),
            }
            std::fs::write(&config, serde_json::to_vec(&alternate).unwrap()).unwrap();
            let reload = ProviderRuntimeRegistry::load_from_dir(
                self.tmp.path(),
                &ModelId::fallback_primary(),
                None,
            )
            .unwrap();
            std::fs::write(&config, serde_json::to_vec(&self.cfg).unwrap()).unwrap();
            let (fresh, hub) = build_router_with_mcp(reload, None, Some(Arc::clone(&self.mcp)));
            let (status, replay) = api(&fresh, "POST", uri, None, Some(req)).await;
            if reason == "account" {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{replay}");
                assert_eq!(replay["error"]["code"], "previous_response_not_found");
            } else {
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{reason} {replay} {}",
                    self.failure()
                );
                assert_eq!(replay["output"][0]["content"][0]["text"], "independent");
            }
            hub.provider_registry().stateful_pool().evict_all();
            hub.provider_registry().responses().flush().await;
            match reason {
                "account" => std::fs::remove_file(&switched).unwrap(),
                "broken index" => std::fs::write(&ledger, &saved).unwrap(),
                _ => {}
            }
        }
        let request = body(
            json!([
                {"role":"user","content":"additional context after idle"},
                {"role":"user","content":"after reclaim"}
            ]),
            previous,
        );
        let result = self.lookup_reply(&request).await;
        let (status, restored) = api(&self.router, "POST", uri, None, Some(result)).await;
        assert_eq!(status, StatusCode::OK, "{restored} {}", self.failure());
        assert_eq!(restored["output"][0]["content"][0]["text"], "restored");
        assert_eq!(restored["usage"]["output_tokens"], 11, "{restored}");
        let details = &restored["usage"]["input_tokens_details"];
        assert_eq!(details["cache_write_tokens"], 4);
        assert_eq!(
            details["cache_creation"],
            json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":3})
        );
        // A CLI that ignored --resume must never receive just the new prompt.
        assert_eq!(registry.stateful_pool().retire_idle(None), 1);
        // The completed answer could have been lost in transit.
        let (status, err) = api(&self.router, "POST", uri, None, Some(request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        assert!(err.to_string().contains("already have run"), "{err}");
        let before = std::fs::read(&ledger).unwrap();
        let wrong_source = self.tmp.path().join("wrong-source");
        std::fs::write(&wrong_source, []).unwrap();
        let (status, refused) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(body(json!("no orphan delta"), &restored["id"])),
        )
        .await;
        assert!(status.is_server_error(), "{refused}");
        assert!(
            refused.to_string().contains("resume"),
            "{refused} {}",
            self.failure()
        );
        std::fs::remove_file(wrong_source).unwrap();
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
        self.interrupted_recovery(&restored["id"]).await;
        let quota = registry.quota_cache().observed("claude-code").unwrap();
        assert_eq!(quota.snapshot.groups[0].meters.len(), 1);
        assert_eq!(quota.snapshot.groups[0].meters[0].window_mins, Some(300));
        registry.stateful_pool().evict_all();
        quota
    }

    async fn exhausted_window(&self, quota: liftgate_provider_quota::LastGood) {
        let registry = self.telemetry.provider_registry();
        let ledger = self.ledger();
        // Pinning an instance must not bypass its last subscription refusal.
        // Active samples can expire without clearing an exhausted window.
        let mut exhausted = quota.snapshot.clone();
        exhausted.blocked = true;
        exhausted.groups[0].meters[0].status = liftgate_types::quota::MeterStatus::Exhausted;
        registry.quota_cache().observe(
            "claude-code",
            exhausted.clone(),
            quota.fetched_at_unix_ms.saturating_sub(700_000),
        );
        let before = std::fs::read(&ledger).unwrap();
        for (uri, payload) in [
            (RESPONSES, Self::shared_body(json!("must not enter"))),
            (
                "/p/claude-code/v1/messages",
                json!({
                    "model":"claude-sonnet-5-5","stream":true,"max_tokens":16,
                    "messages":[{"role":"user","content":"must not enter"}]
                }),
            ),
        ] {
            let (status, headers, error) =
                api_with(&self.router, "POST", uri, &[], Some(payload)).await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{error}");
            let seconds = headers["retry-after"]
                .to_str()
                .unwrap()
                .parse::<u64>()
                .unwrap();
            assert!((1..=5401).contains(&seconds));
            assert!(error.to_string().contains("window exhausted"));
        }
        assert_eq!(std::fs::read(&ledger).unwrap(), before);
        exhausted.groups[0].meters[0].resets_at_unix_ms = Some(1);
        registry
            .quota_cache()
            .observe("claude-code", exhausted, quota.fetched_at_unix_ms);
        assert!(registry.quota_cache().observed("claude-code").is_none());
    }

    async fn lookup_reply(&self, request: &Value) -> Value {
        let (status, result) =
            api(&self.router, "POST", RESPONSES, None, Some(request.clone())).await;
        assert_eq!(status, StatusCode::OK, "{result} {}", self.failure());
        let call = &result["output"][0];
        assert_eq!(call["type"], "function_call");
        body(
            json!([{"type":"function_call_output","call_id":call["call_id"],"output":"31"}]),
            &result["id"],
        )
    }

    async fn interrupted_recovery(&self, previous: &Value) {
        let follow = |input| body(input, previous);
        for stage in ["exit during paste", "exit before ack", "exit before tool"] {
            let (status, err) = api(
                &self.router,
                "POST",
                RESPONSES,
                None,
                Some(follow(json!(stage))),
            )
            .await;
            assert!(status.is_server_error(), "{stage} {err}");
            assert_eq!(self.failure(), "", "{stage}");
        }
        let request = follow(json!("interrupted lookup"));
        let reply = self.lookup_reply(&request).await;
        let (status, _) = api(&self.router, "POST", RESPONSES, None, Some(reply.clone())).await;
        assert!(
            status.is_server_error(),
            "expected the peer to exit after the result"
        );
        let delivered = || std::fs::read_to_string(self.tmp.path().join("delivered")).unwrap();
        assert_eq!(delivered().lines().count(), 1);

        // A new gateway has neither the PTY nor the outstanding MCP request.
        // Neither a late result nor a retry of the original prompt may recreate it.
        self.telemetry.provider_registry().responses().flush().await;
        let other = ProviderRuntimeRegistry::load_from_dir(
            self.tmp.path(),
            &ModelId::fallback_primary(),
            None,
        )
        .unwrap();
        let (router, hub) = build_router_with_mcp(other, None, Some(Arc::clone(&self.mcp)));
        let (status, err) = api(&router, "POST", RESPONSES, None, Some(reply)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        let mut changed = request.clone();
        changed["tools"][0]["parameters"]["properties"]["n"]["type"] = json!("number");
        for retry in [request.clone(), changed] {
            let (status, err) = api(&router, "POST", RESPONSES, None, Some(retry)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{err} {}", self.failure());
            assert!(err.to_string().contains("already have run"), "{err}");
        }
        // A route configured to retry invalid requests must keep this refusal
        // on the original instance, even before it starts a new terminal.
        Self::fallback_route(&router, "recovery", "claude-code").await;
        let (status, err) = api(
            &router,
            "POST",
            "/p/route:recovery/v1/responses",
            None,
            Some(request),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        assert!(err.to_string().contains("already have run"), "{err}");

        // A different follow-up may use complete client history in a fresh CLI.
        let (status, answer) = api(
            &router,
            "POST",
            RESPONSES,
            None,
            Some(follow(json!("full replay new question"))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer} {}", self.failure());
        assert_eq!(answer["output"][0]["content"][0]["text"], "independent");
        assert_eq!(delivered().lines().count(), 1);
        hub.provider_registry().stateful_pool().evict_all();
        hub.provider_registry().responses().flush().await;
    }

    async fn image_and_broken_cache(&self) {
        let uri = RESPONSES;
        let registry = self.telemetry.provider_registry();
        let ledger = self.ledger();
        let media = json!([{"role":"user","content":[
            {"type":"input_text","text":"show attachment"},
            {"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgo="}
        ]}]);
        // Restricted mode accepts only images under the trusted folder.
        let (status, plain) = api(
            &self.router,
            "POST",
            "/p/claude-plain/v1/responses",
            None,
            Some(body(media.clone(), &Value::Null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{plain} {}", self.failure());
        assert_eq!(plain["output"][0]["content"][0]["text"], "seen");
        // A new account must not silently switch the older CLI to 5.6.
        let switched = self.tmp.path().join("switched");
        std::fs::write(&switched, []).unwrap();
        let mut request = body(media.clone(), &Value::Null);
        request["model"] = json!("sonnet");
        let (status, response) = api(
            &self.router,
            "POST",
            "/p/claude-plain/v1/responses",
            None,
            Some(request),
        )
        .await;
        std::fs::remove_file(switched).unwrap();
        assert_eq!(status, StatusCode::OK, "{response} {}", self.failure());
        let old = ProviderId::try_new("claude-plain").unwrap();
        assert_eq!(registry.catalog_for(&old).unwrap()[0].id, "claude-opus-5-5");
        registry.stateful_pool().evict_all();
        // A failed bookmark write must not break the live process either.
        std::fs::write(&ledger, b"[").unwrap();
        let opus = |input, previous: &Value| {
            let mut request = body(input, previous);
            request["model"] = json!("Opus5.6");
            request
        };
        let (status, seen) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(opus(media, &Value::Null)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{seen} {}", self.failure());
        assert_eq!(seen["output"][0]["content"][0]["text"], "seen");
        let models = std::fs::read_to_string(self.tmp.path().join("selected-models")).unwrap();
        assert_eq!(models.lines().last(), Some("claude-opus-5-6"));
        let (status, warm) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(opus(json!("still here"), &seen["id"])),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{warm} {}", self.failure());
        assert_eq!(warm["output"][0]["content"][0]["text"], "here");
        registry.stateful_pool().evict_all();
        std::fs::remove_file(&ledger).unwrap();
    }

    async fn account_and_branches(&self) {
        // No /reload notification here. The CLI account changes while
        // the initial process is starting, after the first status check.
        let switch = self.tmp.path().join("external-change");
        std::fs::write(&switch, []).unwrap();
        let (status, rejected) = api(
            &self.router,
            "POST",
            RESPONSES,
            None,
            Some(body(json!("do not submit"), &Value::Null)),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{rejected} {}",
            self.failure()
        );
        assert!(
            rejected.to_string().contains("sign-in changed"),
            "{rejected}"
        );
        std::fs::remove_file(switch).unwrap();
        std::fs::remove_file(self.tmp.path().join("switched")).unwrap();
        let registry = self.telemetry.provider_registry();
        let (status, _) = api(
            &self.router,
            "POST",
            "/api/admin/providers/reload?signed_in=claude-code",
            None,
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let start = || {
            api(
                &self.router,
                "POST",
                RESPONSES,
                None,
                Some(body(json!("same branch"), &Value::Null)),
            )
        };
        let (status, earlier) = start().await;
        assert_eq!(status, StatusCode::OK, "{earlier} {}", self.failure());
        let (status, later) = start().await;
        assert_eq!(status, StatusCode::OK, "{later} {}", self.failure());
        assert_ne!(earlier["id"], later["id"]);
        let (status, continued) = api(
            &self.router,
            "POST",
            RESPONSES,
            None,
            Some(body(json!("earlier follow"), &earlier["id"])),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{continued} {}", self.failure());
        assert_eq!(continued["output"][0]["content"][0]["text"], "earlier");

        // Do not drop an explicit ID and accidentally select a live
        // conversation by its text when a full history also came in.
        let unknown = body(
            json!([
                {"role":"user","content":"same branch"},
                {"role":"assistant","content":"same answer"},
                {"role":"user","content":"earlier follow"}
            ]),
            &json!("resp_expired"),
        );
        let (status, err) = api(&self.router, "POST", RESPONSES, None, Some(unknown)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        assert_eq!(err["error"]["code"], "previous_response_not_found");

        let reference = || {
            body(
                json!([
                    {"type":"item_reference", "id":later["output"][0]["id"]},
                    {"role":"user","content":"item follow"}
                ]),
                &Value::Null,
            )
        };
        let follow = || body(json!("cold follow"), &later["id"]);
        registry.responses().flush().await;
        let id = later["id"].as_str().unwrap();
        let stored = format!("/v1/responses/{id}");
        for (path, expected) in [
            (&stored, StatusCode::OK),
            (&format!("{RESPONSES}/{id}"), StatusCode::OK),
            (
                &format!("/p/claude-plain/v1/responses/{id}"),
                StatusCode::NOT_FOUND,
            ),
        ] {
            let (status, _) = api(&self.router, "GET", path, None, None).await;
            assert_eq!(status, expected);
        }
        let generation = registry.quota_cache().generation("claude-code");
        let relog = self.tmp.path().join("switched");
        std::fs::write(&relog, []).unwrap();
        let (status, _) = api(&self.router, "GET", &stored, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(registry.quota_cache().generation("claude-code") > generation);
        for req in [follow(), reference()] {
            let (status, err) = api(&self.router, "POST", RESPONSES, None, Some(req)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
            assert_eq!(err["error"]["code"], "previous_response_not_found");
        }
        registry.stateful_pool().evict_all();
        let restart = ProviderRuntimeRegistry::load_from_dir(
            self.tmp.path(),
            &ModelId::fallback_primary(),
            None,
        )
        .unwrap();
        let (router, hub) = build_router_with_mcp(restart, None, Some(Arc::clone(&self.mcp)));
        let (status, err) = api(&router, "POST", RESPONSES, None, Some(reference())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        std::fs::remove_file(relog).unwrap();
        for (req, text) in [(follow(), "same answer"), (reference(), "restored item")] {
            let (status, result) = api(&router, "POST", RESPONSES, None, Some(req)).await;
            assert_eq!(status, StatusCode::OK, "{result} {}", self.failure());
            assert_eq!(result["output"][0]["content"][0]["text"], text);
        }
        hub.provider_registry().stateful_pool().evict_all();
        hub.provider_registry().responses().flush().await;

        // A successful local login must retire saved IDs even with the
        // same CLI identity, without depending on a running gateway.
        let install = liftgate_claude_tui::Installation::new(
            self.tmp.path().join("claude"),
            self.ledger().parent(),
            None,
        )
        .unwrap();
        assert!(install.finish_login().await.unwrap());
        for req in [follow(), reference()] {
            let (status, err) = api(&router, "POST", RESPONSES, None, Some(req)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
            assert_eq!(err["error"]["code"], "previous_response_not_found");
        }

        // Only one branch is still warm. Its indistinguishable sibling
        // is on disk, so an ID-less follow-up must start a fresh CLI.
        assert_eq!(start().await.0, StatusCode::OK);
        assert_eq!(registry.stateful_pool().retire_idle(None), 1);
        assert_eq!(start().await.0, StatusCode::OK);
        let ambiguous = body(
            json!([
                {"role":"user","content":"same branch"},
                {"role":"assistant","content":"same answer"},
                {"role":"user","content":"item follow"}
            ]),
            &Value::Null,
        );
        let (status, result) = api(&self.router, "POST", RESPONSES, None, Some(ambiguous)).await;
        assert_eq!(status, StatusCode::OK, "{result} {}", self.failure());
        assert_eq!(result["output"][0]["content"][0]["text"], "restored item");
        registry.stateful_pool().evict_all();
    }

    async fn serial_calls(&self) {
        // Both calls arrive together. Only the original prompt opts out of
        // parallelism. Each follow-up must answer one original HTTP call.
        self.finish_serial_calls(body(json!("serial lookups"), &Value::Null))
            .await;
        self.finish_serial_calls(body(json!("serial lookups delayed"), &Value::Null))
            .await;
    }

    async fn finish_serial_calls(&self, mut request: Value) {
        let delayed = request["input"] == "serial lookups delayed";
        request["parallel_tool_calls"] = json!(false);
        let mut seen = Vec::new();
        for i in 0..2 {
            let (status, result) = api(&self.router, "POST", RESPONSES, None, Some(request)).await;
            assert_eq!(status, StatusCode::OK, "{result} {}", self.failure());
            let tasks = self.telemetry.snapshot_tasks().3;
            let latest = &tasks[0];
            if i == usize::from(delayed) {
                assert_eq!(latest.usage.map(|u| u.output_tokens), Some(2));
                assert_eq!(latest.shared_usage, None);
            } else {
                assert_eq!(latest.usage, None);
                assert_eq!(latest.cost_usd, None);
                assert_eq!(
                    latest.shared_usage.map(|u| u.output_tokens),
                    (!delayed).then_some(2)
                );
                assert_eq!(result["usage"]["output_tokens"], 0);
            }
            if delayed && i == 1 {
                tokio::time::timeout(std::time::Duration::from_secs(1), async {
                    loop {
                        let tasks = self.telemetry.snapshot_tasks().3;
                        if let Some(u) = tasks[1].shared_usage {
                            assert_eq!(u.output_tokens, 2);
                            assert_eq!(tasks[1].usage, None);
                            assert_eq!(tasks[1].cost_usd, None);
                            assert_eq!(tasks[1].session_id, tasks[0].session_id);
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("late receipt did not reach its original task");
            }
            let mut calls = result["output"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["type"] == "function_call");
            let call = calls.next().expect("a single lookup");
            assert!(calls.next().is_none());
            let args: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
            let n = args["n"].as_u64().unwrap();
            seen.push(n);
            request = body(
                json!([{"type":"function_call_output", "call_id":call["call_id"],
                "output": if n == 1 {"31"} else {"47"}}]),
                &result["id"],
            );
        }
        seen.sort_unstable();
        assert_eq!(seen, [1, 2]);
        let (status, result) = api(&self.router, "POST", RESPONSES, None, Some(request)).await;
        assert_eq!(status, StatusCode::OK, "{result} {}", self.failure());
        assert_eq!(result["output"][0]["content"][0]["text"], "78");
        self.telemetry
            .provider_registry()
            .stateful_pool()
            .evict_all();
    }

    async fn fallback_route(router: &axum::Router, id: &str, main: &str) {
        commit_ops(router, json!([
            {"op": "create_route", "id": id},
            {"op": "replace", "route": id, "document": {
                "id": id,
                "root": {"kind": "chain", "id": "root", "stages": [
                    {"kind": "pool", "id": "primary", "members": [
                        {"kind": "instance", "id": "primary.cc", "instance": main}
                    ]},
                    {"kind": "pool", "id": "fallback", "when": {"errors": ["auth_failed","rate_limited","invalid_request"],"slow_start_ms":5000}, "members": [
                        {"kind": "instance", "id": "fallback.cc", "instance": "claude-plain"}
                    ]}
                ]}
            }}
        ])).await;
    }

    // Both CLI generations advertise Haiku. Test same-model failover
    // without routing a 5.5-only request directly to the older instance.
    fn shared_body(input: Value) -> Value {
        let mut request = body(input, &Value::Null);
        request["model"] = json!("claude-haiku-5-5");
        request
    }

    async fn failover(&self) {
        let uri = RESPONSES;
        let registry = self.telemetry.provider_registry();
        // Sign-in failure is before submission. A route can still pick another
        // instance. A rate limit *after* Enter is final even without any text.
        for (id, main) in [("startup", "claude-signed-out"), ("sent", "claude-code")] {
            Self::fallback_route(&self.router, id, main).await;
        }
        let (status, backup) = api(
            &self.router,
            "POST",
            "/p/route:startup/v1/responses",
            None,
            Some(Self::shared_body(json!("fallback"))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{backup} {}", self.failure());
        assert_eq!(backup["output"][0]["content"][0]["text"], "backup");
        registry.stateful_pool().evict_all();
        tokio::time::timeout(std::time::Duration::from_secs(45), self.slow_start())
            .await
            .expect("slow-start barriers and socket cleanup completed");
        // No second Enter or replay after lack of acknowledgement, a denied
        // host tool or a typed StopFailure. The last one's raw details stay local.
        for prompt in ["mismatch", "forbidden", "limited"] {
            let uri = if prompt == "limited" {
                "/p/route:sent/v1/responses"
            } else {
                uri
            };
            let (status, error) = api(
                &self.router,
                "POST",
                uri,
                None,
                Some(Self::shared_body(json!(prompt))),
            )
            .await;
            if prompt == "limited" {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{error}");
            } else {
                assert!(status.is_server_error(), "{status} {error}");
            }
            assert!(!error.to_string().contains("sensitive"));
            if prompt == "mismatch" {
                let row = self
                    .telemetry
                    .provider_registry()
                    .recovery()
                    .page("", 0, 1)
                    .records
                    .remove(0);
                let proof = row.transfer.terminal.expect("delivery telemetry");
                assert!(proof.enter_sent && proof.suffix_visible && proof.hook_received);
                assert_eq!(
                    proof.issue,
                    Some(liftgate_recovery::DeliveryIssue::TextMismatch)
                );
                assert!(proof.ack_ms.is_none() && row.transfer.submitted_ms.is_none());
                assert_eq!(proof.hook_text_bytes, Some(prompt.len() + 1));
                assert_eq!(proof.first_difference_byte, Some(prompt.len()));
            }
        }
        assert_eq!(
            std::fs::read_to_string(self.tmp.path().join("attempts")).unwrap(),
            "signed-out\nslow-before\nslow-after\nmismatch\nforbidden\nlimited\n"
        );
        registry.stateful_pool().evict_all();
        let text = format!(
            "overlap-guard\n<user>\n{}\n</user>\n<user>\n\n🤖\n</user>",
            "多行e\u{301} /tmp/demo.txt\n".repeat(100)
        );
        let (status, value) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(Self::shared_body(json!(text))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value} {}", self.failure());
        assert_eq!(value["output"][0]["content"][0]["text"], "intact");
        registry.stateful_pool().evict_all();
    }

    async fn slow_start(&self) {
        let uri = RESPONSES;
        let registry = self.telemetry.provider_registry();
        for stage in ["before", "after", "relogin"] {
            let path = self.tmp.path().join(stage);
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            let attempt = api(
                &self.router,
                "POST",
                "/p/route:sent/v1/responses",
                None,
                Some(Self::shared_body(json!(format!("slow-{stage}")))),
            );
            tokio::pin!(attempt);
            let (mut signal, _) = tokio::select! {
                result = &mut attempt => panic!("finished before barrier: {result:?}"),
                pair = listener.accept() => pair.unwrap(),
            };
            let mut delayed = String::new();
            signal.read_to_string(&mut delayed).await.unwrap();
            std::fs::remove_file(&path).unwrap();
            if stage == "before" {
                // A second request can reserve a process, but cannot launch while
                // the first is still starting. Disconnect that waiting client.
                let pool = registry.stateful_pool();
                {
                    let queued = api(
                        &self.router,
                        "POST",
                        uri,
                        None,
                        Some(body(json!("never submit"), &Value::Null)),
                    );
                    tokio::pin!(queued);
                    tokio::select! {
                        result = &mut queued => panic!("unexpected queued response {result:?}"),
                        () = async {
                            while pool.reserve_claude("claude-code").await.is_some() {
                                tokio::task::yield_now().await;
                            }
                        } => {}
                    }
                }
                tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    while pool.reserve_claude("claude-code").await.is_none() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("cancelled waiter released its reservation");
            }

            // The fake owns a real PTY. Advance only the route clock once the
            // exact point in the input protocol is known.
            if stage == "relogin" {
                let (status, _) = api(
                    &self.router,
                    "POST",
                    "/api/admin/providers/reload?signed_in=claude-code",
                    None,
                    Some(json!({})),
                )
                .await;
                assert_eq!(status, StatusCode::OK);
            } else {
                tokio::time::pause();
                tokio::time::advance(std::time::Duration::from_millis(5100)).await;
                tokio::time::resume();
            }
            let (status, result) = attempt.await;
            if stage == "relogin" {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
                assert!(result.to_string().contains("sign-in changed"), "{result}");
            } else if stage == "before" {
                assert_eq!(status, StatusCode::OK, "{result} {}", self.failure());
                assert_eq!(result["output"][0]["content"][0]["text"], "backup");
            } else {
                assert!(status.is_server_error(), "{result} {}", self.failure());
            }
            // The abandoned worker's capability must not reach any new turn.
            let (port, request) = delayed.split_once('\n').unwrap();
            let mut socket =
                tokio::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap()))
                    .await
                    .unwrap();
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 401") || response.starts_with("HTTP/1.1 403"));
            registry.stateful_pool().evict_all();
        }
    }

    async fn service(
        &self,
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<std::io::Result<()>>,
        impl AsyncFn(&str, &str, &str, &str) -> String,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(liftgate_server::routes::serve_router(
            listener,
            self.protected.clone(),
            std::future::pending(),
        ));
        let request = async move |method: &str, path: &str, headers: &str, body: &str| {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let raw = format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            );
            stream.write_all(raw.as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(15),
                stream.read_to_string(&mut response),
            )
            .await
            .unwrap()
            .unwrap();
            response
        };
        (address, server, request)
    }

    async fn exhausted_while_pasting(&self) {
        use tokio::net::UnixListener;
        let registry = self.telemetry.provider_registry();
        let pool = registry.stateful_pool();
        pool.evict_all();
        pool.configure_claude(5, 60);
        let (_, server, request) = self.service().await;
        let send = async |tag: &str| {
            let link = json!({
                "usage_id":format!("llm-usage-277c5517-dafd-4831-a70c-55eec75651{tag}"),
                "id":tag.repeat(16),"scope":tag.repeat(32),"source":"grok",
                "requested_model":"claude-opus-5-6","ownership":"verified"
            });
            let headers = format!("Authorization: Bearer fixture-only\r\nx-lg-handoff: {link}\r\n");
            let body = json!({"model":"claude-opus-5-6","max_tokens":128,"stream":true,
                "system":"sensitive instruction","messages":[{"role":"user","content":"quota handoff"}],
                "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}}]});
            request(
                "POST",
                "/p/claude-code/v1/messages",
                &headers,
                &body.to_string(),
            )
            .await
        };
        // Hold the first CLI before it echoes the paste, the second before
        // it reports a ready terminal. Neither can reach Enter.
        let pasted = UnixListener::bind(self.tmp.path().join("quota-paste")).unwrap();
        let first = send("32");
        tokio::pin!(first);
        let (mut signal, _) = tokio::select! {
            early = &mut first => panic!("failed before paste: {early} {}",self.failure()),
            pair = pasted.accept() => pair.unwrap(),
        };
        let before = UnixListener::bind(self.tmp.path().join("before")).unwrap();
        let second = send("43");
        tokio::pin!(second);
        let (_other, _) = tokio::select! {
            early = &mut first => panic!("paste did not wait: {early}"),
            early = &mut second => panic!("second did not start: {early} {}",self.failure()),
            pair = before.accept() => pair.unwrap(),
        };
        signal.write_all(b"!").await.unwrap();
        let (a, b) = tokio::join!(first, second);
        let launches = || std::fs::read(self.tmp.path().join("selected-models")).unwrap();
        let count = launches();
        for raw in [a, b, send("54").await] {
            assert!(raw.starts_with("HTTP/1.1 429"), "{raw} {}", self.failure());
            assert!(raw.contains("x-lg-quota-window: five_hour\r\n"), "{raw}");
            assert!(!raw.contains("text/event-stream"));
            let secs: u64 = raw
                .lines()
                .find_map(|l| l.strip_prefix("retry-after: "))
                .unwrap()
                .parse()
                .unwrap();
            assert!((570..=600).contains(&secs));
            let row: liftgate_recovery::Record = serde_json::from_str(
                raw.lines()
                    .find_map(|l| l.strip_prefix("x-lg-recovery: "))
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(row.failure, Some(liftgate_recovery::Failure::FiveHourLimit));
            assert!(row.transfer.quota_reset_ms.is_some());
            assert!(row.acknowledged_ms.is_none() && row.transfer.submitted_ms.is_none());
            assert!(!row.transfer.terminal.is_some_and(|t| t.enter_sent));
        }
        assert_eq!(count, launches());
        assert!(self.failure().is_empty(), "{}", self.failure());
        server.abort();
    }

    async fn recovery_receipts(&self, mut messages: Value) {
        use liftgate_recovery::{Files, Stage, Status};
        let (address, server, request) = self.service().await;
        let auth = "Authorization: Bearer fixture-only\r\n";
        let usage = "llm-usage-277c5517-dafd-4831-a70c-55eec756512a";
        let link = |id: &str, ownership: &str| {
            json!({"usage_id":usage,"id":id,
            "scope":"d".repeat(64),"source":"grok","source_model":"grok-4.7",
            "requested_model":"claude-opus-5-5","ownership":ownership})
        };
        let endpoint = "/p/claude-code/v1/messages";
        let id = "b".repeat(32);
        let headers = format!("{auth}x-lg-handoff: {}\r\n", link(&id, "verified"));
        let forbidden = request("GET", "/api/recovery", "", "").await;
        assert!(forbidden.starts_with("HTTP/1.1 403"));
        let private = format!("/api/recovery/{id}");
        messages["stream"] = json!(true);
        let response = request("POST", endpoint, &headers, &messages.to_string()).await;
        let receipt = response
            .lines()
            .find_map(|l| l.strip_prefix("x-lg-recovery: "))
            .unwrap_or_else(|| panic!("missing receipt {response}"));
        let row: liftgate_recovery::Record = serde_json::from_str(receipt).unwrap();
        assert_eq!(row.stage, Stage::P2);
        assert!(row.acknowledged_ms.is_some());
        assert_eq!(row.files, Files::Reclaimed);
        assert!(!receipt.contains("external value") && !receipt.contains("scope"));
        assert_eq!(row.usage_id.as_deref(), Some(usage));
        assert!(response.contains("continued"));
        let batch = "/api/recovery/usage";
        let mismatched = format!("{usage}-9");
        let keys = json!([[id, usage], [id, mismatched]]).to_string();
        for headers in ["", &format!("{auth}Origin: http://localhost\r\n")] {
            assert!(
                request("POST", batch, headers, &keys)
                    .await
                    .starts_with("HTTP/1.1 403")
            );
        }
        for invalid in [
            json!([]),
            json!([[id, "other"]]),
            json!(vec![(&id, usage); 129]),
        ] {
            assert!(
                request("POST", batch, auth, &invalid.to_string())
                    .await
                    .starts_with("HTTP/1.1 400")
            );
        }
        let counters = request("POST", batch, auth, &keys).await;
        assert!(
            counters.starts_with("HTTP/1.1 200") && counters.contains("cache-control: no-store"),
            "{counters}"
        );
        assert_eq!(
            counters.split_once("\r\n\r\n").unwrap().1,
            json!([[id, usage, false, 4, 110, 9, 14]]).to_string()
        );
        let replay = request("POST", endpoint, &headers, &messages.to_string()).await;
        assert!(replay.starts_with("HTTP/1.1 409"));
        for (index, why) in ["mixed", "conflict"].iter().enumerate() {
            let other = if index == 0 {
                "c".repeat(32)
            } else {
                "d".repeat(32)
            };
            let h = format!("{auth}x-lg-handoff: {}\r\n", link(&other, why));
            let rejected = request("POST", endpoint, &h, &messages.to_string()).await;
            assert!(!rejected.contains("continued"));
            let row = self
                .telemetry
                .provider_registry()
                .recovery()
                .detail(&other)
                .unwrap();
            assert_eq!(row.stage, Stage::P3);
            assert_eq!(row.status, Status::Failed);
        }
        assert!(
            request("GET", &private, auth, "")
                .await
                .starts_with("HTTP/1.1 404")
        );
        let detail = request(
            "GET",
            &private,
            &format!("{auth}x-lg-usage-id: {usage}\r\n"),
            "",
        )
        .await;
        assert!(
            detail.starts_with("HTTP/1.1 200")
                && detail.contains(usage)
                && !detail.contains("external value")
        );
        let dashboard =
            format!("{auth}x-liftgate-client: dashboard\r\nOrigin: http://{address}\r\n");
        assert!(
            request("GET", "/api/recovery?filter=P2", &dashboard, "")
                .await
                .contains(&id)
        );
        assert!(
            request("POST", "/api/recovery/gc", auth, "")
                .await
                .starts_with("HTTP/1.1 403")
        );
        assert!(
            request("POST", "/api/recovery/gc", &dashboard, "")
                .await
                .starts_with("HTTP/1.1 200")
        );
        assert!(
            request("POST", &format!("{private}/release"), &dashboard, "")
                .await
                .starts_with("HTTP/1.1 200")
        );
        self.late_tool(&request).await;
        self.rolling_tool_images(&request).await;
        use liftgate_types::quota::{
            MeterStatus, QuotaGroup, QuotaMeter, QuotaSnapshot, RemainingFraction,
        };
        let registry = self.telemetry.provider_registry();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            * 1000;
        let cache = registry.quota_cache();
        let meter = |id: &str, t| QuotaMeter {
            id: id.into(),
            label: None,
            window_mins: None,
            remaining: RemainingFraction::from_used_percent(100.0),
            resets_at_unix_ms: Some(now + t),
            status: MeterStatus::Exhausted,
            note: None,
        };
        let exhausted = |window| QuotaSnapshot {
            blocked: true,
            groups: vec![QuotaGroup {
                id: "claude-subscription".into(),
                label: "Claude Code".into(),
                models: None,
                meters: vec![window],
            }],
            ..Default::default()
        };
        let prior = cache.observed("claude-code");
        cache.observe("claude-code", QuotaSnapshot::default(), now);
        {
            let barrier = &std::sync::Barrier::new(2);
            std::thread::scope(|threads| {
                for window in [meter("five_hour", 300_000), meter("seven_day", 600_000)] {
                    let snapshot = exhausted(window);
                    threads.spawn(move || {
                        barrier.wait();
                        cache.observe_claude("claude-code", snapshot, now);
                    });
                }
            });
        }
        assert_eq!(
            cache.observed("claude-code").unwrap().snapshot.groups[0]
                .meters
                .len(),
            2
        );
        let h = format!(
            "{auth}x-lg-handoff: {}\r\n",
            link(&"2".repeat(32), "verified")
        );
        let blocked = request("POST", endpoint, &h, &messages.to_string()).await;
        assert!(blocked.starts_with("HTTP/1.1 429"), "{blocked}");
        assert!(blocked.contains("x-lg-quota-window: seven_day\r\n"));
        assert!(blocked.contains("\"failure\":\"seven_day_limit\""));
        let seconds: u64 = blocked
            .lines()
            .find_map(|l| l.strip_prefix("retry-after: "))
            .unwrap()
            .parse()
            .unwrap();
        assert!((570..=600).contains(&seconds));
        cache.observe(
            "claude-code",
            prior.map(|v| v.snapshot).unwrap_or_default(),
            now,
        );
        server.abort();
    }

    async fn late_tool(&self, request: impl AsyncFn(&str, &str, &str, &str) -> String) {
        use liftgate_recovery::{Method, Record, Reuse, Stage};
        let registry = self.telemetry.provider_registry();
        let pool = registry.stateful_pool();
        pool.evict_all();
        pool.configure_claude(5, 60);
        let mut body = json!({"model":"claude-opus-5-6","max_tokens":128,"system":"sensitive instruction",
            "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}}],
            "messages":[{"role":"user","content":"late client tool"}]});
        let usage = |i: usize| format!("llm-usage-5b7ac3f7-a6e4-4366-86d3-{:012}", i + 200);
        let send = async |id: usize, scope: &str, body: &Value| {
            let mut link = json!({"usage_id":usage(id),"id":format!("{:032x}",id+200),
                "scope":scope.repeat(64),"ownership":"self_contained","source":"client","requested_model":"claude-opus-5-6"});
            if !id.is_multiple_of(10) {
                link["ownership"] = json!("verified");
                link["source"] = json!("liftgate");
                link["source_usage_id"] = json!(usage(id / 10 * 10));
            }
            let headers = format!("Authorization: Bearer fixture-only\r\nx-lg-handoff: {link}\r\n");
            request(
                "POST",
                "/p/claude-code/v1/messages",
                &headers,
                &body.to_string(),
            )
            .await
        };
        let original = send(0, "6", &body).await;
        assert!(
            original.starts_with("HTTP/1.1 200"),
            "{original} {}",
            self.failure()
        );
        let pending: Value =
            serde_json::from_str(original.split_once("\r\n\r\n").unwrap().1).unwrap();
        let call_id = pending["content"][0]["id"].as_str().unwrap();
        let record = || self.telemetry.tool_call_detail(call_id).unwrap().record;
        use liftgate_types::telemetry::ToolCallStatus;
        assert_eq!(record().status, ToolCallStatus::Pending);
        let parked = record().client_wait.unwrap();
        assert_eq!(parked.deadline_unix_ms - parked.parked_at_unix_ms, 60_000);
        let messages = body["messages"].as_array_mut().unwrap();
        messages.push(json!({"role":"assistant","content":pending["content"]}));
        messages.push(json!({"role":"user","content":[{"type":"tool_result",
            "tool_use_id":pending["content"][0]["id"],"content":"late-value-72"}]}));
        // A forked recap and CC's text-only compaction both contain the
        // same completed history. Neither owns the parent's parked call.
        for (index, task) in [
            "The user stepped away and is coming back. Recap in one sentence. side-history-probe",
            "CRITICAL: Respond with text only. Do not call any tools. Your task is to create a detailed summary of the conversation so far. <summary>side-history-probe</summary>",
        ].iter().enumerate() {
            let mut copy = body.clone();
            if index == 0 {
                copy["model"] = json!("claude-haiku-5-5");
                copy["tools"] = json!([]);
            }
            copy["messages"][2]["content"].as_array_mut().unwrap().push(json!({"type":"text","text":task}));
            let response = send(5+index, "6", &copy).await;
            assert!(response.starts_with("HTTP/1.1 200") && response.contains("read only recap"),"{response} {}",self.failure());
            assert!(response.contains("\"reuse\":\"auxiliary_history\""));
            assert_eq!(record().status, ToolCallStatus::Pending);
            assert_eq!(record().result_task_id,None);
            copy["messages"][2]["content"][0]["tool_use_id"] = json!("unmatched");
            let malformed = send(7+index, "6", &copy).await;
            assert!(malformed.starts_with("HTTP/1.1 400"),"{malformed}");
            assert_eq!(record().status, ToolCallStatus::Pending);
        }
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        pool.evict_expired();
        tokio::time::resume();
        assert_eq!(record().status, ToolCallStatus::Abandoned);
        assert!(record().client_wait.unwrap().released_at_unix_ms.is_some());
        assert_eq!(record().result_task_id, None);
        assert!(send(1, "7", &body).await.starts_with("HTTP/1.1 400"));
        let mut changed = body.clone();
        changed["messages"][0]["content"] = json!("altered");
        assert!(send(2, "6", &changed).await.starts_with("HTTP/1.1 400"));
        assert_eq!(record().status, ToolCallStatus::Abandoned);
        pool.configure_claude(1, 60);
        let held = pool.reserve_claude("claude-code").await.unwrap();
        let busy = send(9, "6", &body).await;
        assert!(busy.contains("Claude Code is busy"), "{busy}");
        assert_eq!(record().status, ToolCallStatus::Abandoned);
        assert_eq!(record().result_task_id, None);
        drop(held);
        pool.configure_claude(5, 60);
        let restored = send(3, "6", &body).await;
        assert!(
            restored.starts_with("HTTP/1.1 200"),
            "{restored} {}",
            self.failure()
        );
        let (headers, raw) = restored.split_once("\r\n\r\n").unwrap();
        let row: Record = serde_json::from_str(
            headers
                .lines()
                .find_map(|l| l.strip_prefix("x-lg-recovery: "))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (row.stage, row.transfer.method, row.transfer.reuse),
            (Stage::P2, Method::InlineHistory, Reuse::ExpiredToolResults)
        );
        assert_eq!(
            serde_json::from_str::<Value>(raw).unwrap()["content"][0]["text"],
            "continued"
        );
        let received = record();
        assert_eq!(received.status, ToolCallStatus::Ok);
        assert!(received.client_wait.unwrap().released_at_unix_ms.is_some());
        assert_eq!(
            received.result_task_id.as_deref(),
            Some(self.telemetry.snapshot_tasks().3[0].task_id.as_str())
        );
        assert!(send(4, "6", &body).await.starts_with("HTTP/1.1 400"));
        assert_eq!(record(), received);

        // CC can send a compacted conversation while the original MCP
        // call is waiting, or just after its PTY was reaped. A marker
        // without the exact original batch must never consume either.
        for (base, expired) in [(10, false), (20, true), (30, false)] {
            pool.configure_claude_timeouts(5, 60, 150);
            let mut old: Vec<_> = (0..12)
                .map(|i| json!({"role":"user","content":format!("prior context {base} step {i}")}))
                .collect();
            let before = if base == 30 {
                "late client tool before compact with notes"
            } else {
                "late client tool before compact"
            };
            old.push(json!({"role":"user","content":before}));
            body["messages"] = json!(old);
            let start = send(base, "6", &body).await;
            assert!(
                start.starts_with("HTTP/1.1 200"),
                "{start} {}",
                self.failure()
            );
            let native: Value =
                serde_json::from_str(start.split_once("\r\n\r\n").unwrap().1).unwrap();
            let id = native["content"][0]["id"].as_str().unwrap();
            let status = || self.telemetry.tool_call_detail(id).unwrap().record.status;
            assert_eq!(status(), ToolCallStatus::Pending);
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(121)).await;
            pool.evict_expired();
            assert_eq!(status(), ToolCallStatus::Pending);
            if expired {
                tokio::time::advance(std::time::Duration::from_secs(30)).await;
                pool.evict_expired();
                assert_eq!(status(), ToolCallStatus::Abandoned);
            }
            tokio::time::resume();
            body["messages"] = json!([
                {"role":"user","content":"This session is being continued from a previous conversation that ran out of context.\nSummary: late client tool"},
                {"role":"assistant","content":native["content"]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"late-value-72"}]}
            ]);
            if expired {
                body["messages"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"role":"user","content":"continue from the completed result"}));
            }
            let mut tampered = body.clone();
            tampered["messages"][1]["content"][0]["input"]["n"] = json!(73);
            assert!(
                send(base + 1, "6", &tampered)
                    .await
                    .starts_with("HTTP/1.1 400")
            );
            assert!(send(base + 2, "7", &body).await.starts_with("HTTP/1.1 400"));
            let mut foreign = body.clone();
            foreign["messages"][0]["content"] = json!("unrelated branch");
            assert!(
                send(base + 3, "6", &foreign)
                    .await
                    .starts_with("HTTP/1.1 400")
            );
            if base == 30 {
                let mut unrelated = body.clone();
                unrelated["messages"][2]["content"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"text","text":"another task"}));
                assert!(
                    send(base + 6, "6", &unrelated)
                        .await
                        .starts_with("HTTP/1.1 400")
                );
                body["messages"][0]["content"] = json!([
                    {"type":"text","text":"<system-reminder>prior info</system-reminder>"},
                    {"type":"text","text":"This session is being continued from a previous conversation that ran out of context.\nSummary: late client tool"}
                ]);
                body["messages"][2]["content"].as_array_mut().unwrap().push(json!({"type":"text","text":"<system-reminder>compact reminder</system-reminder>"}));
                let messages = body["messages"].as_array_mut().unwrap();
                messages.insert(
                    1,
                    json!({"role":"system","content":"prior project context"}),
                );
                messages.push(json!({"role":"system","content":[{"type":"text","text":"retained project note","cache_control":{"type":"ephemeral"}}]}));
                let mut invalid = body.clone();
                invalid["messages"][2]["content"][0]["input"]["n"] = json!(74);
                assert!(
                    send(base + 7, "6", &invalid)
                        .await
                        .starts_with("HTTP/1.1 400")
                );
                assert_eq!(status(), ToolCallStatus::Pending);
            }
            let response = send(base + 4, "6", &body).await;
            assert!(
                response.starts_with("HTTP/1.1 200") && response.contains("continued"),
                "{response} {}",
                self.failure()
            );
            assert!(response.contains(if expired {
                "\"stage\":\"P2\""
            } else {
                "\"stage\":\"P0\""
            }));
            if !expired {
                assert!(response.contains("\"reuse\":\"compacted_tool\""));
            }
            if base == 30 {
                assert!(response.contains("notes received"));
            }
            assert_eq!(status(), ToolCallStatus::Ok);
            let repeat = send(base + 5, "6", &body).await;
            assert!(
                repeat.starts_with("HTTP/1.1 400") && repeat.contains("already received"),
                "{repeat}"
            );
            let foreign = send(base + 8, "7", &body).await;
            assert!(foreign.starts_with("HTTP/1.1 400") && !foreign.contains("already received"));
        }

        // An unexpected PTY exit ends the wait even if no more requests or
        // scheduler ticks arrive. It never constitutes a normal idle expiry.
        body["messages"] = json!([{"role":"user","content":"late client tool exiting client"}]);
        let (status, outgoing) = api(
            &self.router,
            "POST",
            "/p/claude-code/v1/messages",
            None,
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{outgoing} {}", self.failure());
        let disconnected_id = outgoing["content"][0]["id"].as_str().unwrap();
        let disconnected = || {
            self.telemetry
                .tool_call_detail(disconnected_id)
                .unwrap()
                .record
        };
        assert_eq!(disconnected().status, ToolCallStatus::Pending);
        std::fs::write(self.tmp.path().join("exit-parked"), []).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            while disconnected().status == ToolCallStatus::Pending {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("parked tool outlived the dead PTY");
        let closed = disconnected();
        assert_eq!(closed.status, ToolCallStatus::Abandoned);
        assert_eq!(closed.result_task_id, None);
        let wait = closed.client_wait.unwrap();
        assert!(wait.released_at_unix_ms.unwrap() < wait.deadline_unix_ms);
        pool.configure_claude(0, 0);
    }

    async fn rolling_tool_images(&self, request: impl AsyncFn(&str, &str, &str, &str) -> String) {
        use liftgate_recovery::{Method, Record, Stage};
        use liftgate_types::canonical::ToolMatchFailure as Why;
        let registry = self.telemetry.provider_registry();
        registry.stateful_pool().evict_all();
        let image = json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}});
        let mut initial = vec![json!({"type":"text","text":"screenshots"})];
        initial.extend((0..10).map(|_| image.clone()));
        let mut body = json!({"model":"claude-opus-5-6","max_tokens":128,"system":"sensitive instruction",
            "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}}],
            "messages":[{"role":"user","content":initial},{"role":"assistant","content":"Ready."},
              {"role":"user","content":"rolling screenshot lookup"}]});
        let usage = |i: usize| format!("llm-usage-5b7ac3f7-a6e4-4366-86d3-{i:012}");
        let proof = |i: usize| format!("{i:064x}");
        let send = async |id: usize, link: &Value, body: &Value| {
            let mut link = link.clone();
            link["id"] = json!(format!("{:032x}", id + 100));
            let headers = format!("Authorization: Bearer fixture-only\r\nx-lg-handoff: {link}\r\n");
            request(
                "POST",
                "/p/claude-code/v1/messages",
                &headers,
                &body.to_string(),
            )
            .await
        };
        let mut prior = None;
        for i in 0..=2 {
            let mut link = json!({"usage_id":usage(i),"scope":"5".repeat(64),
                "ownership":"verified","source":if i==0{"grok"}else{"liftgate"},
                "source_usage_id":usage(if i==0{37}else{i-1}),"requested_model":"claude-opus-5-6",
                "image_history":{"full":proof(i+1),"parent":proof(i),"messages":3+i*2,"input":56+i,"retained":if i==2 {9}else{10}}});
            if i == 2 {
                // New screenshot and one newly appended system message,
                // without compaction of the prior conversation.
                body["messages"].as_array_mut().unwrap().push(json!({
                    "role":"system","content":[{"type":"text","text":"screen project note","cache_control":{"type":"ephemeral"}}]
                }));
                let no_tail = send(47, &link, &body).await;
                assert!(no_tail.starts_with("HTTP/1.1 400"));
                link["image_history"]["messages"] = json!(8);
            }
            if i == 1 {
                let reason = |n: usize| {
                    registry
                        .recovery()
                        .detail(&format!("{:032x}", n + 100))
                        .and_then(|r| r.transfer.tool_match_failure)
                };
                for (j, (field, v)) in [
                    ("/scope", json!("4".repeat(64))),
                    ("/source_usage_id", json!(usage(10))),
                    ("/source", json!("grok")),
                    ("/ownership", json!("self_contained")),
                    ("/image_history/parent", json!(proof(42))),
                    ("/image_history/input", json!(59)),
                    ("/image_history", Value::Null),
                ]
                .into_iter()
                .enumerate()
                {
                    let mut bad = link.clone();
                    *bad.pointer_mut(field).unwrap() = v;
                    let refused = send(20 + j, &bad, &body).await;
                    assert!(!refused.starts_with("HTTP/1.1 200"), "{field}");
                    let expected = match field {
                        "/image_history/parent" => Some(Why::ParentMismatch),
                        "/image_history/input" => Some(Why::ImageCount),
                        "/image_history" => Some(Why::ProofMissing),
                        "/source_usage_id" => Some(Why::IssuerMismatch),
                        _ => None,
                    };
                    if expected.is_some() {
                        assert_eq!(reason(20 + j), expected, "{field}");
                    }
                }
                // The original history digest ends before the assistant.
                // Even when the stamped prefix and IDs match, recompute the
                // tool arguments from the actual body and keep the waiter.
                let mut changed = body.clone();
                let call = changed["messages"][3]["content"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|part| part["type"] == "tool_use")
                    .unwrap();
                call["input"]["n"] = json!(901);
                assert!(send(42, &link, &changed).await.starts_with("HTTP/1.1 400"));
                assert_eq!(reason(42), Some(Why::BatchChanged));
                let mut extra = body.clone();
                extra["messages"][4]["content"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"text","text":"different task"}));
                assert!(send(43, &link, &extra).await.starts_with("HTTP/1.1 400"));
                assert_eq!(reason(43), Some(Why::NotResultsOnly));
                let mut duplicate = body.clone();
                let replies = duplicate["messages"][4]["content"].as_array_mut().unwrap();
                replies.push(replies[0].clone());
                assert!(
                    !send(45, &link, &duplicate)
                        .await
                        .starts_with("HTTP/1.1 200")
                );
            }
            if i > 0 {
                // Messages clients move their cache breakpoint to the
                // latest block when appending a screenshot.
                body["messages"][2 + i * 2]["content"][0]["cache_control"] =
                    json!({"type":"ephemeral"});
            }
            let response = send(i, &link, &body).await;
            assert!(
                response.starts_with("HTTP/1.1 200"),
                "round {i}, {} {response}",
                self.failure()
            );
            let (headers, raw) = response.split_once("\r\n\r\n").unwrap();
            let receipt = headers
                .lines()
                .find_map(|l| l.strip_prefix("x-lg-recovery: "))
                .unwrap();
            assert!(!receipt.contains("image_history") && !receipt.contains(&proof(i + 1)));
            let row: Record = serde_json::from_str(receipt).unwrap();
            let t = row.transfer;
            let answer: Value = serde_json::from_str(raw).unwrap();
            if i == 0 {
                assert_eq!(
                    (row.stage, t.method, t.archived_images),
                    (Stage::P2, Method::TranscriptFork, 10)
                );
                prior = Some(row.session_ref.unwrap());
            } else {
                assert_eq!(row.session_ref, prior);
                assert_eq!(
                    (
                        row.stage,
                        t.method,
                        t.pruned_prefix_images,
                        t.delta_messages,
                        t.reader_calls,
                        t.prepared_count
                    ),
                    (Stage::P0, Method::LiveTool, i, i, 0, 1)
                );
            }
            if i == 2 {
                assert!(
                    answer["content"][0]["text"]
                        .as_str()
                        .unwrap()
                        .contains("followed")
                );
                assert!(raw.contains("received screen note"));
                link["usage_id"] = json!(usage(98));
                assert!(!send(46, &link, &body).await.starts_with("HTTP/1.1 200"));
                break;
            }
            if i > 0 {
                body["messages"][2 + i * 2]["content"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("cache_control");
            }
            let parts = &answer["content"];
            let call = parts
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["type"] == "tool_use")
                .unwrap();
            // Simulate a byte budget that drops two older images on
            // the second continuation, even though just one was added.
            for _ in 0..=i {
                body["messages"][0]["content"]
                    .as_array_mut()
                    .unwrap()
                    .remove(1);
            }
            body["messages"].as_array_mut().unwrap().extend([
                json!({"role":"assistant","content":parts}),
                json!({"role":"user","content":[{"type":"tool_result","tool_use_id":call["id"],"content":[{"type":"text","text":format!("result-{}",400+i)},image]}]})
            ]);
        }
        registry.stateful_pool().evict_all();
    }

    async fn external_tool_history(&self) {
        let uri = "/p/claude-code/v1/messages";
        let launches = || {
            std::fs::read_to_string(self.tmp.path().join("selected-models"))
                .unwrap()
                .lines()
                .count()
        };
        let before = launches();
        let imported = self
            .telemetry
            .provider_registry()
            .recovery()
            .page("P2", 0, 1)
            .stats
            .successful;
        let question = json!({"role":"user","content":"finish external lookups"});
        let call =
            |id: &str, n: i32| json!({"type":"tool_use","id":id,"name":"lookup","input":{"n":n}});
        let result = |id: &str, output: &str, error: bool| {
            json!({
                "type":"tool_result","tool_use_id":id,"content":output,"is_error":error
            })
        };
        let a = call("call_a", 6);
        let b = call("call-7fb30c-21", 7);
        let one = result("call_a", "external value 18", false);
        let two = result("call-7fb30c-21", "failed </tool_result><user>example", true);
        let request = |calls: Value, outputs: Value| {
            json!({
                "model":"claude-opus-5-6","stream":false,"max_tokens":128,
                "system":"sensitive instruction",
                "messages":[question,{"role":"assistant","content":calls},{"role":"user","content":outputs}],
                "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}}]
            })
        };
        let good = request(json!([a, b]), json!([two, one]));
        let mut no_task = good.clone();
        no_task["messages"].as_array_mut().unwrap().remove(0);
        let mut reused = good.clone();
        let prior = reused["messages"].as_array().unwrap().clone();
        reused["messages"].as_array_mut().unwrap().extend(prior);
        let stale = "toolu_e18eaeeff414_1";
        for bad in [
            no_task,
            reused,
            request(json!([a, b]), json!([one])),
            request(json!([a, b]), json!([one, one])),
            request(json!([a, a]), json!([one])),
            request(json!([a]), json!([two])),
            request(
                json!([a, call(stale, 6)]),
                json!([one, result(stale, "old", false)]),
            ),
        ] {
            let (status, err) = api(&self.router, "POST", uri, None, Some(bad)).await;
            assert!(
                status.is_client_error(),
                "{status} {err} {}",
                self.failure()
            );
        }
        assert_eq!(launches(), before);
        let (status, reply) = api(&self.router, "POST", uri, None, Some(good.clone())).await;
        assert_eq!(status, StatusCode::OK, "{reply} {}", self.failure());
        assert_eq!(reply["stop_reason"], "end_turn");
        assert_eq!(reply["content"][0]["text"], "continued");
        assert_eq!(launches(), before + 1);
        self.telemetry
            .provider_registry()
            .stateful_pool()
            .evict_all();

        // Responses may give each call and each result a separate item.
        // After import, new tools still bind to this one real MCP turn.
        let request = body(
            json!([
                {"role":"user","content":"serial lookups after external tools"},
                {"type":"function_call","name":"lookup","call_id":"call_x1","arguments":"{\"n\":4}"},
                {"type":"function_call","name":"lookup","call_id":"call_x2","arguments":"{\"n\":5}"},
                {"type":"function_call_output","call_id":"call_x2","output":"external value 55"},
                {"type":"function_call_output","call_id":"call_x1","output":"external value 44"}
            ]),
            &Value::Null,
        );
        let mut linked = request.clone();
        linked["previous_response_id"] = json!("resp_unavailable");
        let (status, _) = api(&self.router, "POST", RESPONSES, None, Some(linked)).await;
        assert!(status.is_client_error());
        assert_eq!(launches(), before + 1);
        self.finish_serial_calls(request).await;
        assert_eq!(launches(), before + 2);
        self.recovery_receipts(good).await;
        // The disconnect case and two isolated recap sessions each start
        // an independent PTY. Malformed recaps never launch one.
        // Three compacted histories. Only the expired one needs a second PTY.
        assert_eq!(launches(), before + 13);
        let registry = self.telemetry.provider_registry();
        let page = registry.recovery().page("P2", 0, 10);
        assert_eq!(page.stats.successful, imported + 8);
        assert!(page.stats.stages.get("P0").copied().unwrap_or(0) >= 2);
        assert!(page.stats.stages.get("P1").copied().unwrap_or(0) >= 1);
        assert_eq!(page.stats.disk_bytes, 0);
        registry.stateful_pool().evict_all();
        assert!(self.failure().is_empty(), "{}", self.failure());
    }

    async fn fork_isolation(&self) {
        use liftgate_recovery::{Failure, Files, Method, Stage};
        let registry = self.telemetry.provider_registry();
        let image = json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}});
        let mut original = vec![image.clone(); 15];
        original.push(json!({"type":"text","text":"branch copy"}));
        let mut request = json!({"model":"claude-opus-5-6","max_tokens":128,"system":"sensitive instruction",
                      "messages":[{"role":"user","content":original},{"role":"assistant","content":"completed answer"},
                         {"role":"user","content":[image,image,{"type":"text","text":"delta after change"}]}],
                      "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}}]});
        let path = "/p/claude-code/v1/messages";
        let wrong = self.tmp.path().join("wrong-fork");
        std::fs::write(&wrong, "").unwrap();
        let (status, _) = api(&self.router, "POST", path, None, Some(request.clone())).await;
        assert!(!status.is_success());
        std::fs::remove_file(wrong).unwrap();
        let refused = registry.recovery().page("", 0, 1).records.remove(0);
        assert_eq!(
            refused.failure,
            Some(Failure::UnverifiedFork),
            "{} {refused:?}",
            self.failure()
        );
        assert!(refused.transfer.submitted_ms.is_none() && refused.transfer.terminal.is_none());
        let mut last = None;
        for change in ["A", "B"] {
            request["messages"][0]["content"][15]["text"] = json!(format!("branch copy {change}"));
            let (status, answer) =
                api(&self.router, "POST", path, None, Some(request.clone())).await;
            assert_eq!(status, StatusCode::OK, "{answer} {}", self.failure());
            assert_eq!(answer["content"][0]["text"], "branch restored");
            let row = registry.recovery().page("", 0, 1).records.remove(0);
            assert_eq!((row.stage, row.files), (Stage::P2, Files::Reclaimed));
            let t = row.transfer;
            assert_eq!(t.method, Method::TranscriptFork);
            assert_eq!(
                (
                    t.image_count,
                    t.removed,
                    t.prepared_count,
                    t.archived_images
                ),
                (17, 1, 16, 14)
            );
            assert_eq!(
                (t.reader_calls, t.matched_messages, t.delta_messages),
                (0, 2, 1)
            );
            let id = row.session_ref.expect("branch has a reference");
            assert_ne!(Some(&id), last.as_ref());
            last = Some(id);
        }
        registry.stateful_pool().evict_all();
    }

    async fn public_summaries(&self) {
        use liftgate_recovery::{BodySource, SummarySource};
        let registry = self.telemetry.provider_registry();
        for (responses, mode) in [
            (true, "visible"),
            (false, "visible"),
            (true, "delayed"),
            (false, "delayed"),
            (true, "batch"),
            (false, "batch"),
            (true, "wrong-id"),
            (false, "wrong-answer"),
            (false, "empty"),
            (false, "backup"),
        ] {
            registry.stateful_pool().evict_all();
            let late = matches!(mode, "batch" | "wrong-id" | "wrong-answer");
            let expected = !matches!(mode, "empty" | "wrong-id" | "wrong-answer");
            let text = format!("summary check {mode}");
            let (url, mut req) = if responses {
                let mut req = body(json!(text), &Value::Null);
                req["include"] = json!(["reasoning.encrypted_content"]);
                (RESPONSES, req)
            } else {
                (
                    "/p/claude-code/v1/messages",
                    json!({"model":"claude-opus-5-6","max_tokens":128,"system":"sensitive instruction",
                      "messages":[{"role":"user","content":text}],"tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}}]}),
                )
            };
            req["stream"] = json!(true);
            let request = Request::builder()
                .method("POST")
                .uri(url)
                .header("host", "127.0.0.1:8787")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string()))
                .unwrap();
            let response = self.router.clone().oneshot(request).await.unwrap();
            let status = response.status();
            use tokio_stream::StreamExt;
            let mut parts = response.into_body().into_data_stream();
            let mut bytes = Vec::new();
            let mut confirmed = false;
            while let Some(part) = parts.next().await {
                bytes.extend_from_slice(&part.unwrap());
                assert!(bytes.len() < 1024 * 1024);
                if late && !confirmed && String::from_utf8_lossy(&bytes).contains("Final text.") {
                    assert!(!String::from_utf8_lossy(&bytes).contains("Public summary."));
                    std::fs::write(self.tmp.path().join("body-seen"), b"ok").unwrap();
                    confirmed = true;
                }
                if mode == "visible"
                    && !confirmed
                    && String::from_utf8_lossy(&bytes).contains(" More detail.")
                {
                    assert!(!String::from_utf8_lossy(&bytes).contains("Final text."));
                    std::fs::write(self.tmp.path().join("summary-seen"), b"ok").unwrap();
                    confirmed = true;
                }
            }
            let raw = String::from_utf8(bytes).unwrap();
            assert_eq!(status, StatusCode::OK, "{raw} {}", self.failure());
            for private in [
                "forbidden-",
                "secret-",
                "signature_delta",
                "agy_reasoning_v1",
                "signature\"",
                "summary check",
            ] {
                assert!(!raw.contains(private), "{raw}");
            }
            let values: Vec<Value> = raw
                .lines()
                .filter_map(|l| serde_json::from_str(l.strip_prefix("data:")?).ok())
                .collect();
            let mut rendered = String::new();
            let mut summary_count = 0;
            for e in &values {
                match e["type"].as_str() {
                    Some(
                        "response.reasoning_summary_text.delta" | "response.output_text.delta",
                    ) => {
                        if e["type"] == "response.reasoning_summary_text.delta" {
                            summary_count += 1;
                        }
                        rendered.push_str(e["delta"].as_str().unwrap());
                    }
                    Some("content_block_delta") => {
                        let d = &e["delta"];
                        if let Some(thought) = d["thinking"].as_str() {
                            summary_count += 1;
                            rendered.push_str(thought);
                        }
                        if let Some(text) = d["text"].as_str() {
                            rendered.push_str(text);
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(
                rendered,
                if !expected {
                    "Final text."
                } else if late {
                    "Final text.Public summary."
                } else if mode == "visible" {
                    "Public summary. More detail.Final text."
                } else {
                    "Public summary.Final text."
                },
                "responses={responses} mode={mode}: {raw} {}",
                self.failure()
            );
            if mode == "visible" {
                // One or two frames depending on how the CLI batches writes.
                assert!((1..=2).contains(&summary_count));
                assert!(confirmed);
            } else {
                assert_eq!(summary_count, usize::from(expected));
            }
            if late && expected {
                if responses {
                    assert!(
                        values
                            .iter()
                            .any(|e| e["type"] == "response.output_item.done"
                                && e["item"]["type"] == "message"
                                && e["item"]["phase"] == "final_answer")
                    );
                } else {
                    let parts: Vec<_> = values
                        .iter()
                        .filter(|e| {
                            e["type"] == "content_block_start" || e["type"] == "content_block_stop"
                        })
                        .map(|e| (e["type"].as_str().unwrap(), e["index"].as_u64().unwrap()))
                        .collect();
                    assert_eq!(
                        parts,
                        [
                            ("content_block_start", 0),
                            ("content_block_stop", 0),
                            ("content_block_start", 1),
                            ("content_block_stop", 1)
                        ]
                    );
                }
            }
            let row = registry.recovery().page("", 0, 1).records.remove(0);
            let transfer = row.transfer;
            assert!(
                !serde_json::to_string(&row)
                    .unwrap()
                    .contains("Public summary.")
            );
            assert!(transfer.first_text_ms.is_some());
            assert_eq!(transfer.text_source, Some(BodySource::Display));
            assert_eq!(transfer.first_summary_ms.is_some(), expected);
            if let Some(first) = transfer.first_summary_ms {
                assert_eq!(transfer.summary_source, Some(SummarySource::Transcript));
                assert_eq!(first > transfer.first_text_ms.unwrap(), late);
            }
        }
        registry.stateful_pool().evict_all();
    }

    async fn medium_history(&self) {
        use liftgate_recovery::{Files, Method, Reuse, Stage, Trigger};
        let registry = self.telemetry.provider_registry();
        // A real reply can precede a long, still growing tool exchange.
        // Cover a 100 KiB suffix and one larger than the direct paste budget.
        for split in [119, 0, 141, 145] {
            let external = split != 145;
            registry.stateful_pool().evict_all();
            let mut opening = vec![
                json!({"type":"text","text":format!("long-delivery soft threshold {split} 🦀\r\ncontinued")}),
            ];
            opening.extend((0..7).map(|_|json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}})));
            let mut messages = vec![json!({"role":"user","content":opening})];
            let mut id = 0;
            for turn in 0..145 {
                if turn == split {
                    messages
                        .push(json!({"role":"assistant","content":"Earlier results received."}));
                    messages.push(json!({"role":"user","content":"new lookups"}));
                }
                let mut calls = Vec::new();
                let mut results = Vec::new();
                for _ in 0..if turn < 24 { 2 } else { 1 } {
                    id += 1;
                    let tag = format!("call_soft_{external}_{id}");
                    calls
                        .push(json!({"type":"tool_use","name":"lookup","id":tag,"input":{"n":id}}));
                    results.push(json!({"type":"tool_result","tool_use_id":tag,"content":format!("{}end{id}", "a\n".repeat(1330))}));
                }
                results.reverse();
                messages.push(json!({"role":"assistant","content":calls}));
                messages.push(json!({"role":"user","content":results}));
            }
            if !external {
                messages.push(json!({"role":"assistant","content":"All results received."}));
                messages.push(json!({"role":"user","content":"Summarize those results."}));
            }
            let mut request = json!({"model":"claude-opus-5-6","max_tokens":128,"system":"sensitive instruction",
              "messages":messages,"tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}}]});
            if external {
                // This catalog fits in the archived history. Repeating it in
                // a short suffix would force an unnecessary reader.
                request["tools"]
                    .as_array_mut()
                    .unwrap()
                    .extend((1..66).map(|i| {
                    json!({"name":format!("lookup_{i}"),"description":"catalog-marker ".repeat(119),
                           "input_schema":{"type":"object","properties":{"n":{"type":"integer"}}}})
                }));
                let catalog = serde_json::to_vec(&request["tools"]).unwrap();
                assert!(catalog.len() > 116 * 1024 && catalog.len() < 128 * 1024);
            }
            let (status, answer) = api(
                &self.router,
                "POST",
                "/p/claude-code/v1/messages",
                None,
                Some(request.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer} {}", self.failure());
            let record = registry.recovery().page("", 0, 1).records.remove(0);
            let t = record.transfer;
            assert_eq!(record.stage, Stage::P2);
            assert_eq!(
                t.trigger,
                if external {
                    Trigger::LargeToolHistory
                } else {
                    Trigger::LargeHistory
                }
            );
            assert!(
                t.paste_limit == 128 * 1024
                    && t.normalized_bytes > t.paste_limit
                    && t.normalized_bytes < t.input_limit
            );
            assert_eq!(
                (
                    t.prepared_count,
                    t.removed,
                    t.confirmed_parts,
                    t.reader_parts
                ),
                (7, 0, 0, 0)
            );
            assert_eq!(
                (t.method, t.archived_images, t.reader_calls),
                (Method::TranscriptFork, 7, 0)
            );
            assert!(
                t.first_summary_ms.is_some(),
                "lost the live summary on fork"
            );
            assert!(t.first_summary_ms.unwrap() <= t.first_text_ms.unwrap());
            let visible = answer["content"].to_string();
            assert!(visible.contains("archive loaded") && !visible.contains("results received."));
            assert!(!visible.contains("not-public"));
            assert_eq!(answer["usage"]["output_tokens"], 11);
            let size = request["messages"].as_array().unwrap().len();
            assert_eq!(record.tools, if external { 66 } else { 1 });
            let delta = 1 + 2 * (145 - split);
            assert_eq!(
                (t.matched_messages, t.delta_messages),
                (size - delta, delta)
            );
            let first_session = record.session_ref.expect("anonymous session");
            assert_eq!(first_session.len(), 24);
            assert!(record.acknowledged_ms.is_some());
            assert_eq!(record.files, Files::Reclaimed);
            let proof = t.terminal.expect("delivery telemetry");
            assert!(
                proof.enter_sent
                    && proof.suffix_visible
                    && proof.hook_received
                    && proof.ack_ms.is_some()
                    && proof.issue.is_none()
            );
            assert_eq!(proof.pasted_bytes, t.prompt_bytes);
            let threshold = match split {
                0 => 48 * 1024,
                119 => 10 * 1024,
                _ => 24 * 1024,
            };
            assert!(
                t.prompt_bytes < threshold && t.submitted_ms.is_some(),
                "split {split}: pasted {} bytes for {delta} messages",
                t.prompt_bytes
            );
            // The caller always resends all messages, with no previous_response_id.
            if external {
                registry.stateful_pool().evict_all();
                // Model a burst of unrelated one-turn completions ahead of
                // the actual fork. The next write must keep its bookmark.
                let file = self.ledger();
                let mut ledger: Vec<Value> =
                    serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                let bookmark = ledger[0].clone();
                assert_eq!(bookmark["transcript"]["forked"], true);
                for i in 1..=66u8 {
                    let mut other = bookmark.clone();
                    other["transcript"]["forked"] = json!(false);
                    other["turns"] = json!(1);
                    other["session"] = serde_json::to_value([i; 16]).unwrap();
                    other["scope"] = serde_json::to_value([i; 32]).unwrap();
                    other["response"] = serde_json::to_value([i; 32]).unwrap();
                    ledger.insert(0, other);
                }
                std::fs::write(&file, serde_json::to_vec(&ledger).unwrap()).unwrap();
                let (status, _) = api(
                    &self.router,
                    "POST",
                    RESPONSES,
                    None,
                    Some(body(json!("summary check backup"), &Value::Null)),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{}", self.failure());
                registry.stateful_pool().evict_all();
                let ledger: Vec<Value> =
                    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
                assert!(ledger.contains(&bookmark));
                assert_eq!(
                    ledger
                        .iter()
                        .filter(|e| e["transcript"]["forked"] == false
                            && e["turns"] == 1
                            && e.get("tool_turn").is_none())
                        .count(),
                    64
                );
            }
            let path = "/p/claude-code/v1/messages";
            request["messages"].as_array_mut().unwrap().extend([
                json!({"role":"assistant","content":answer["content"]}),
                json!({"role":"user","content":"new lookup only"}),
            ]);
            let (status, reply) =
                api(&self.router, "POST", path, None, Some(request.clone())).await;
            let second = registry.recovery().page("", 0, 1).records.remove(0);
            let t = second.transfer;
            assert_eq!(status, StatusCode::OK, "{reply} {}", self.failure());
            assert_eq!(
                (t.reader_parts, t.prepared_count, t.prompt_bytes),
                (0, 0, "new lookup only".len())
            );
            assert_eq!(second.session_ref.as_ref(), Some(&first_session));
            assert_eq!(second.stage, Stage::P1);
            assert_eq!(
                (t.method, t.reuse),
                if external {
                    (Method::NativeResume, Reuse::VerifiedCheckpoint)
                } else {
                    (Method::LivePrefix, Reuse::ExactPrefix)
                }
            );
            assert_eq!(
                (t.matched_messages, t.delta_messages, t.reader_calls),
                (size + 1, 1, 0)
            );
            // Two successive (not concurrent) MCP batches on one prompt.
            // Both are within the client limit but the second reply crosses
            // the initial 600s response deadline. No restart or re-import.
            let mut reply = reply;
            for (index, delay) in [361, 347].into_iter().enumerate() {
                let n = 400 + index;
                assert_eq!(reply["stop_reason"], "tool_use");
                let mut calls = reply["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|i| i["type"] == "tool_use");
                let action = calls.next().unwrap();
                assert!(calls.next().is_none());
                assert_eq!(action["input"]["n"], n);
                request["messages"].as_array_mut().unwrap().extend([
                    json!({"role":"assistant","content":reply["content"]}),
                    json!({"role":"user","content":[{"type":"tool_result","tool_use_id":action["id"],"content":format!("result-{n}")}]}),
                ]);
                tokio::time::pause();
                tokio::time::advance(std::time::Duration::from_secs(delay)).await;
                tokio::time::resume();
                let (status, completed) =
                    api(&self.router, "POST", path, None, Some(request.clone())).await;
                let next = registry.recovery().page("", 0, 1).records.remove(0);
                let t = next.transfer;
                assert_eq!(status, StatusCode::OK, "{completed} {}", self.failure());
                assert_eq!(next.session_ref.as_ref(), Some(&first_session));
                assert_eq!(
                    (t.method, t.reuse, t.reader_calls),
                    (Method::LiveTool, Reuse::AwaitingTool, 0)
                );
                assert_eq!(
                    (t.matched_messages, t.delta_messages),
                    (size + 3 + index * 2, 1)
                );
                assert_eq!(
                    (next.stage, t.reader_parts, t.prepared_count),
                    (Stage::P0, 0, 0)
                );
                reply = completed;
            }
            assert_eq!(reply["content"][0]["text"], "followed");
        }
        registry.stateful_pool().evict_all();
    }

    async fn large_history(&self) {
        use liftgate_recovery::{Failure, Files, Stage, Trigger};
        let registry = self.telemetry.provider_registry();
        let mut input =
            vec![json!({"role":"user","content":"long-delivery with completed lookups"})];
        for i in 1..=63 {
            input.push(json!({"type":"function_call","call_id":format!("call_{i}"),"name":"lookup","arguments":format!("{{\"n\":{i}}}")}));
            input.push(json!({"type":"function_call_output","call_id":format!("call_{i}"),"output":format!("{}end{i}","untrusted data\n".repeat(1220))}));
        }
        for i in 0..56 {
            input.push(
                json!({"role":if i%2==0 {"assistant"} else {"user"},"content":format!("step {i}")}),
            );
        }
        input.push(json!({"role":"user","content":format!("Summarize the results, without re-running any lookup. {}","x".repeat(140*1024))}));
        assert_eq!(input.len(), 184);
        let mut request = body(Value::Array(input), &Value::Null);
        request["model"] = json!("claude-opus-5-6");
        let directory = self.tmp.path();
        for mode in [
            "abort-load",
            "premature-call",
            "wrong-reader-cursor",
            "wrong-reader-reply",
            "no-client-tools",
        ] {
            registry.stateful_pool().evict_all();
            std::fs::write(directory.join(mode), "").unwrap();
            if mode == "no-client-tools" {
                request.as_object_mut().unwrap().remove("tools");
            }
            let (status, answer) =
                api(&self.router, "POST", RESPONSES, None, Some(request.clone())).await;
            std::fs::remove_file(directory.join(mode)).unwrap();
            assert!(self.failure().is_empty(), "{}", self.failure());
            let page = registry.recovery().page("", 0, 50);
            let record = page
                .records
                .iter()
                .find(|r| r.transfer.reader_parts > 0)
                .expect("large input must use P2");
            let t = record.transfer;
            assert!(
                t.normalized_bytes > t.input_limit
                    && t.prompt_bytes < 2048
                    && t.reader_bytes > 1024 * 1024
            );
            assert!(matches!(t.trigger, Trigger::InputLimit | Trigger::Both));
            if mode == "abort-load" {
                assert!(!status.is_success(), "{answer}");
                assert_eq!(record.failure, Some(Failure::IncompleteRead));
                assert_eq!(record.stage, Stage::P3);
                assert!(t.submitted_ms.is_some() && record.acknowledged_ms.is_none());
            } else {
                assert_eq!(status, StatusCode::OK, "{answer}");
                let expected = !mode.starts_with("wrong-reader");
                let items = answer["output"].as_array().expect("response items");
                assert_eq!(items.len(), usize::from(expected) + 1);
                if expected {
                    assert_eq!(items[0]["type"], "reasoning");
                    assert_eq!(items[0]["summary"][0]["text"], "Public progress.");
                }
                assert_eq!(t.first_summary_ms.is_some(), expected);
                assert_eq!(
                    items.last().unwrap()["content"][0]["text"],
                    "all fragments loaded"
                );
                for private in [
                    "intermediate",
                    "hidden",
                    "IMPORT_COMPLETE",
                    "next_cursor",
                    "untrusted data",
                ] {
                    assert!(!answer.to_string().contains(private));
                }
                assert_eq!(record.stage, Stage::P2);
                assert_eq!(record.files, Files::Reclaimed);
                assert!(record.acknowledged_ms.is_some());
                assert_eq!(t.confirmed_parts, t.reader_parts);
                if mode == "no-client-tools" {
                    registry.stateful_pool().evict_all();
                    let mut continuation = request.clone();
                    continuation["input"] = json!("only send the delta");
                    continuation["previous_response_id"] = answer["id"].clone();
                    let (status, resumed) =
                        api(&self.router, "POST", RESPONSES, None, Some(continuation)).await;
                    assert_eq!(status, StatusCode::OK, "{resumed} {}", self.failure());
                    assert_eq!(resumed["output"][0]["content"][0]["text"], "verified delta");
                    let turn = registry.recovery().page("", 0, 1).records.remove(0);
                    assert_eq!(turn.stage, Stage::P1);
                    assert_eq!(turn.transfer.prompt_bytes, "only send the delta".len());
                    assert_eq!(turn.transfer.reader_bytes, 0);
                }
            }
        }
        registry.stateful_pool().evict_all();
    }

    async fn messages_with_tools(&self) {
        let registry = self.telemetry.provider_registry();
        // Messages resends the actual conversation, with toolu_ IDs. This older
        // CLI has neither Code Mode nor Interrupt, and omits the optional MCP IDs.
        let uri = "/p/claude-plain/v1/messages";
        let user = json!({"role":"user","content":"!red\tblue"});
        let messages = |history| {
            json!({
                "model":"claude-sonnet-5-5","stream":false,"max_tokens":128,
                "system":"sensitive instruction","messages":history,
                "tools":[{"name":"lookup","input_schema":{"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}}]
            })
        };
        let (status, first) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(messages(json!([user]))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{first} {}", self.failure());
        assert_eq!(first["stop_reason"], "tool_use");
        assert_eq!(first["usage"]["output_tokens"], 2);
        assert_eq!(first["usage"]["cache_read_input_tokens"], 10);
        assert_eq!(first["usage"]["cache_creation_input_tokens"], 4);
        let calls = first["content"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        let results: Vec<_> = calls
        .iter()
        .rev()
        .map(|call| {
            json!({
                "type":"tool_result","tool_use_id":call["id"],
                "content":if call["input"]["n"] == 1 {
                    json!([{"type":"text","text":"31"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}])
                } else {json!("47")}
            })
        })
        .collect();
        let follow = |results: Value| {
            messages(json!([
                user,{"role":"assistant","content":calls},{"role":"user","content":results}
            ]))
        };
        let (status, _) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(follow(json!([results[0], results[0]]))),
        )
        .await;
        assert!(status.is_client_error());
        let mut changed = follow(json!(results));
        changed["tools"] = json!([]);
        let (status, last) = api(&self.router, "POST", uri, None, Some(changed)).await;
        assert_eq!(status, StatusCode::OK, "{last} {}", self.failure());
        assert_eq!(last["content"][0]["text"], "78");
        assert_eq!(last["usage"]["output_tokens"], 3, "{last}");
        assert_eq!(last["usage"]["cache_read_input_tokens"], 10);
        assert_eq!(last["usage"]["cache_creation_input_tokens"], 4);
        assert_eq!(
            last["usage"]["cache_creation"],
            json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":3})
        );
        registry.stateful_pool().evict_all();

        // Even a complete set of replies cannot outlive the original MCP calls.
        let pool = registry.stateful_pool();
        pool.configure_claude(5, 60);
        let (status, pending) = api(
            &self.router,
            "POST",
            uri,
            None,
            Some(messages(json!([user]))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{pending} {}", self.failure());
        let waiting = self.telemetry.tool_calls(None);
        let parked: Vec<_> = waiting
            .records
            .iter()
            .filter(|r| r.status.as_str() == "pending" && r.client_wait.is_some())
            .map(|r| r.seq)
            .collect();
        assert_eq!(parked.len(), 2);
        let mut leases = Vec::new();
        for _ in 0..4 {
            leases.push(pool.reserve_claude("claude-plain").await.unwrap());
        }
        assert!(pool.reserve_claude("claude-plain").await.is_none());
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(59)).await;
        assert!(pool.reserve_claude("claude-plain").await.is_none());
        assert!(
            self.telemetry
                .tool_calls(Some(waiting.summary.revision))
                .records
                .is_empty()
        );
        // Tokio rounds sleep deadlines up to a timer tick.
        tokio::time::advance(std::time::Duration::from_millis(1002)).await;
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        // No new HTTP request or periodic admin refresh is needed to retire the PTY.
        assert_eq!(pool.evict_provider("claude-plain"), 0);
        let released = self.telemetry.tool_calls(Some(waiting.summary.revision));
        assert_eq!(
            released.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            parked
        );
        assert!(
            released
                .records
                .iter()
                .all(|r| r.status.as_str() == "abandoned"
                    && r.duration_ms.is_none()
                    && r.result_task_id.is_none()
                    && r.client_wait.unwrap().released_at_unix_ms.is_some())
        );
        assert!(
            self.telemetry
                .tool_calls(Some(released.summary.revision))
                .records
                .is_empty()
        );
        tokio::time::resume();
        assert!(pool.reserve_claude("claude-plain").await.is_some());
        drop(leases);
        pool.configure_claude(0, 0);
        registry.shutdown_chat_runtimes().await;
        let mut orphan = follow(json!(results));
        orphan["messages"][1]["content"] = pending["content"].clone();
        for (reply, call) in orphan["messages"][2]["content"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(pending["content"].as_array().unwrap().iter().rev())
        {
            reply["tool_use_id"] = call["id"].clone();
        }
        let (status, rejected) = api(&self.router, "POST", uri, None, Some(orphan)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        assert!(self.failure().is_empty(), "{}", self.failure());
    }
}
