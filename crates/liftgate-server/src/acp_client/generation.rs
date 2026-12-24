use super::*;

/// `agy` runs a workflow, a Python script, on this machine. With an API key no permission rule
/// covers it, and the user's settings can answer every question of `agy` with yes, so its workflows
/// find no Python.
const NO_WORKFLOWS: (&str, &str) = ("ANTIGRAVITY_PYTHON", "liftgate-runs-no-workflows");

impl LiveAcpClient {
    pub(super) async fn spawn_and_handshake(
        &self,
        id: u64,
        gate: Option<&WorkerGate>,
    ) -> Result<LiveAcpGeneration, AcpError> {
        let slot = gate
            .map_or_else(WorkerPermit::acquire, WorkerGate::take_slot)
            .map_err(|source| self.spawn_error(source))?;
        self.start_in(slot, id).await
    }

    /// Runs `--help` in the reserved worker slot first. Contention never populates the capability
    /// cache or needs a second slot on a small host.
    pub(super) async fn start_in(
        &self,
        slot: WorkerPermit,
        id: u64,
    ) -> Result<LiveAcpGeneration, AcpError> {
        let installed = self.installed_at();
        let supported = match self.knows_main_agent(installed) {
            Some(value) => value,
            None => match self.supports_main_agent().await {
                Ok(value) => {
                    *self.main_agent() = Some((installed, value));
                    value
                }
                // No answer. Only an old `agy` does not take the option.
                Err(_) => true,
            },
        };
        if !supported && self.cfg.client_workspace {
            return Err(self.spawn_error(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "this agy CLI does not support --agent",
            )));
        }
        LiveAcpGeneration::start(id, &self.cfg, slot, supported).await
    }

    fn spawn_error(&self, source: std::io::Error) -> AcpError {
        AcpError::SpawnProcess {
            path: self.cfg.binary_path.clone(),
            source,
        }
    }

    async fn supports_main_agent(&self) -> std::io::Result<bool> {
        let mut cmd = Command::new(&self.cfg.binary_path);
        cmd.args(["acp", "--help"])
            .current_dir(&self.cfg.session_cwd)
            .stdin(Stdio::null());
        configure_acp_child_env(&mut cmd, self.cfg.agy_proxy.as_ref());
        configure_command_group(&mut cmd);
        let output =
            tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output()).await??;
        if !output.status.success() {
            return Err(std::io::Error::other("agy acp --help failed"));
        }
        Ok([output.stdout, output.stderr].iter().any(|bytes| {
            String::from_utf8_lossy(bytes)
                .lines()
                .any(|line| line.split_whitespace().next() == Some("--agent"))
        }))
    }
}

impl LiveAcpGeneration {
    pub(super) async fn start(
        id: u64,
        cfg: &LiveAcpConfig,
        slot: WorkerPermit,
        takes_main_agent: bool,
    ) -> Result<Self, AcpError> {
        let canonical_cwd = canonicalize_or_keep(&cfg.session_cwd);
        let cwd_str: Arc<str> = Arc::from(canonical_cwd.to_string_lossy().as_ref());
        if cfg.home.is_some() || cfg.folder.is_some() {
            // Off the async workers: on macOS this unlocks the home's own keychain, which a
            // restart locks.
            let (home, folder) = (cfg.home.clone(), cfg.folder.clone());
            tokio::task::spawn_blocking(move || {
                if let Some(home) = home {
                    home.prepare()?;
                }
                if let Some(folder) = folder {
                    folder.prepare()?;
                }
                Ok::<_, liftgate_provider_instances::HomeError>(())
            })
            .await
            .map_err(std::io::Error::other)
            .and_then(|prepared| prepared.map_err(std::io::Error::other))
            .map_err(|source| AcpError::SpawnProcess {
                path: cfg.binary_path.clone(),
                source,
            })?;
        }

        let mut cmd = Command::new(&cfg.binary_path);
        cmd.arg("acp");
        // The front process and its worker each load a Go runtime. In a small
        // budget, let the official CLI serve the single admitted turn directly.
        let policy = liftgate_resource_budget::limits();
        if policy.process_per_session {
            cmd.arg("--process-per-session");
        }
        if cfg.client_workspace {
            cmd.arg(liftgate_provider_instances::AgyClientWorkspace::AGENT_ARG);
        }
        if let Some(folder) = &cfg.folder {
            cmd.arg("--gemini-dir").arg(folder.path());
            if takes_main_agent && !cfg.client_workspace {
                cmd.arg(liftgate_provider_instances::AgySessionFolder::AGENT_ARG);
            }
        }
        let overrides_customizations = cfg
            .extra_args
            .iter()
            .any(|arg| arg.starts_with("--include-default-customizations"));
        if !overrides_customizations {
            // Strip Antigravity IDE default skills/subagents/slash-commands (~4.5k tokens per
            // session) while keeping built-in `search_web` active.
            cmd.arg("--include-default-customizations=false");
        }
        cmd.args(cfg.extra_args.iter().filter(|arg| {
            !matches!(
                arg.as_str(),
                "--process-per-session" | "--process-per-session=true"
            )
        }))
        .current_dir(&canonical_cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        configure_acp_child_env(&mut cmd, cfg.agy_proxy.as_ref());
        cmd.env(NO_WORKFLOWS.0, NO_WORKFLOWS.1);
        if let Some(home) = &cfg.home {
            home.apply_env(cmd.as_std_mut());
        }
        configure_command_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|source| AcpError::SpawnProcess {
            path: cfg.binary_path.clone(),
            source,
        })?;
        let child_pid = child.id();
        let binary_str: Arc<str> = Arc::from(cfg.binary_path.to_string_lossy().as_ref());
        let started_at_unix_ms = unix_timestamp_ms();

        let job_guard = ProcessGroupGuard::attach(&child)?;

        let stdin = child
            .stdin
            .take()
            .ok_or(AcpError::MissingStdioPipe { stream: "stdin" })?;
        let stdout = child
            .stdout
            .take()
            .ok_or(AcpError::MissingStdioPipe { stream: "stdout" })?;
        let stderr = child
            .stderr
            .take()
            .ok_or(AcpError::MissingStdioPipe { stream: "stderr" })?;

        let cancel = CancellationToken::new();
        let cancel_guard = cancel.clone().drop_guard();

        let cap = cfg.limits.channel_capacity().get();
        let (stdin_tx, stdin_rx) = mpsc::channel::<Bytes>(cap);
        let (abort_tx, abort_rx) = mpsc::channel::<AbortCommand>(cap);
        let pending: Arc<PendingResponseMap> = Arc::new(Mutex::new(HashMap::new()));
        let session_streams = Arc::new(SessionStreamMap {
            prompts: Mutex::new(HashMap::new()),
            commands: tokio::sync::broadcast::channel(8).0,
        });
        let rpc_stats = Arc::new(RpcCounters::default());
        let stderr_log: Arc<Mutex<VecDeque<StderrLogEntry>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));

        let mut tasks = JoinSet::new();

        // 1. Dedicated cancel-safe stdin writer task
        {
            let writer_cancel = cancel.clone();
            tasks.spawn(run_stdin_writer(stdin, stdin_rx, writer_cancel));
        }

        // 2. Cancel-safe bounded stdout JSON-RPC reader task
        {
            let reader_cancel = cancel.clone();
            let reader_pending = Arc::clone(&pending);
            let reader_streams = Arc::clone(&session_streams);
            let reader_stats = Arc::clone(&rpc_stats);
            let replies = stdin_tx.clone();
            let max_line = cfg.limits.max_line_bytes().get();
            tasks.spawn(run_stdout_reader(
                stdout,
                max_line,
                reader_pending,
                reader_streams,
                reader_stats,
                replies,
                reader_cancel,
            ));
        }

        // 3. Cancel-safe bounded stderr drain task + child reaper
        {
            let stderr_cancel = cancel.clone();
            let stderr_ring = Arc::clone(&stderr_log);
            tasks.spawn(async move {
                // The child owns the reservation. A cached transport or model
                // catalog may outlive the process after EOF or memory pressure.
                let _slot = slot;
                let mut reader = FramedRead::new(stderr, LinesCodec::new_with_max_length(64 * 1024));
                loop {
                    tokio::select! {
                        biased;
                        () = stderr_cancel.cancelled() => break,
                        maybe_line = reader.next() => {
                            match maybe_line {
                                Some(Ok(line)) => {
                                    tracing::debug!(target: "agy_acp_stderr", "{line}");
                                    let trimmed = line.trim();
                                    if !trimmed.is_empty() {
                                        let entry = StderrLogEntry {
                                            timestamp_unix_ms: unix_timestamp_ms(),
                                            line: trimmed.to_owned(),
                                        };
                                        let mut guard = match stderr_ring.lock() {
                                            Ok(g) => g,
                                            Err(p) => p.into_inner(),
                                        };
                                        if guard.len() >= MAX_STDERR_LINES {
                                            let _ = guard.pop_front();
                                        }
                                        guard.push_back(entry);
                                    }
                                }
                                Some(Err(err)) => {
                                    tracing::warn!(error = ?err, "agy acp stderr line exceeded bound");
                                }
                                None => break,
                            }
                        }
                    }
                }
                let _ = child.wait().await;
            });
        }

        let inner = Arc::new(LiveAcpInner {
            closed: cancel.clone(),
            next_id: AtomicU64::new(1),
            stdin_tx,
            abort_tx,
            pending,
            session_streams,
            child_pid,
            binary_path: binary_str,
            session_cwd: cwd_str,
            started_at_unix_ms,
            agent_meta: Mutex::new((ACP_PROTOCOL_VERSION, None, None)),
            rpc_stats,
            stderr_log,
            _job_guard: job_guard,
        });

        // 4. Non-blocking abort processor (handles synchronous `Drop` cancellations)
        {
            let abort_inner = Arc::clone(&inner);
            let abort_cancel = cancel.clone();
            tasks.spawn(run_abort_worker(abort_inner, abort_rx, abort_cancel));
        }

        #[cfg(target_os = "linux")]
        if policy.critical_mib > 0 || policy.pressure_mib > 0 {
            let worker = Arc::clone(&inner);
            tasks.spawn(async move {
                let mut low = 0u32;
                loop {
                    tokio::select! {
                        biased;
                        () = worker.closed.cancelled() => break,
                        () = tokio::time::sleep(std::time::Duration::from_millis(policy.memory_poll_ms)) => {}
                    }
                    let available = liftgate_resource_budget::available_mib();
                    low = if available.is_some_and(|mib| mib < policy.pressure_mib) {
                        low.saturating_add(1)
                    } else { 0 };
                    if available.is_some_and(|mib| mib < policy.critical_mib) || low >= policy.pressure_samples {
                        tracing::warn!(available_mib = ?available, "releasing Antigravity worker under memory pressure");
                        worker.closed.cancel();
                        worker._job_guard.terminate_now();
                        break;
                    }
                }
            });
        }

        let generation = Self {
            id,
            inner,
            tasks: Mutex::new(tasks),
            cancel,
            _cancel_guard: cancel_guard,
        };

        // Perform ACP `initialize` handshake; on failure, explicitly await `shutdown()` so worker
        // tasks and the OS Job Object release executable image locks before returning (critical
        // for synchronous `BinarySwapGuard` rollback on Windows).
        let init_res: InitializeResult = match generation
            .inner
            .call_rpc(
                "initialize",
                InitializeParams {
                    protocol_version: ACP_PROTOCOL_VERSION,
                    client_capabilities: ClientCapabilities {
                        fs: FsCapabilities {
                            read_text_file: false,
                            write_text_file: false,
                        },
                        terminal: false,
                    },
                    client_info: ClientInfo {
                        name: "liftgate",
                        version: env!("CARGO_PKG_VERSION"),
                    },
                },
            )
            .await
        {
            Ok(res) => res,
            Err(err) => {
                generation.shutdown().await;
                return Err(err);
            }
        };

        tracing::info!(
            generation_id = id,
            pid = ?child_pid,
            protocol_version = init_res.protocol_version,
            agent = ?init_res.agent_info,
            "connected to Antigravity ACP server"
        );
        {
            let (agent_name, agent_version) = match &init_res.agent_info {
                Some(info) => (Some(info.name.clone()), Some(info.version.clone())),
                None => (None, None),
            };
            let mut guard = match generation.inner.agent_meta.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = (init_res.protocol_version, agent_name, agent_version);
        }

        Ok(generation)
    }

    pub(super) async fn create_session_once(
        &self,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
        models_tx: &watch::Sender<Arc<[AvailableModel]>>,
    ) -> Result<SessionNewResult, AcpError> {
        let meta = if system_append.trim().is_empty() {
            None
        } else {
            Some(SessionNewMeta {
                antigravity: AntigravityNewMeta {
                    system_prompt: SystemPromptAppendMeta {
                        append: system_append,
                    },
                },
            })
        };
        let res: SessionNewResult = self
            .inner
            .call_rpc(
                "session/new",
                SessionNewParams {
                    cwd: &self.inner.session_cwd,
                    mcp_servers,
                    meta,
                },
            )
            .await?;

        if !res.models.available_models.is_empty() {
            let new_slice: Arc<[AvailableModel]> =
                Arc::from(res.models.available_models.clone().into_boxed_slice());
            let _ = models_tx.send(new_slice);
        }

        Ok(res)
    }

    pub(super) async fn resume_session_once(
        &self,
        session_id: &SessionId,
        system_append: &str,
        mcp_servers: &[McpServerConfig],
        models_tx: &watch::Sender<Arc<[AvailableModel]>>,
    ) -> Result<SessionNewResult, AcpError> {
        let meta = if system_append.trim().is_empty() {
            None
        } else {
            Some(SessionNewMeta {
                antigravity: AntigravityNewMeta {
                    system_prompt: SystemPromptAppendMeta {
                        append: system_append,
                    },
                },
            })
        };
        let res: SessionNewResult = self
            .inner
            .call_rpc(
                "session/resume",
                SessionResumeParams {
                    session_id: session_id.as_str(),
                    cwd: &self.inner.session_cwd,
                    mcp_servers,
                    meta,
                },
            )
            .await?;

        if !res.models.available_models.is_empty() {
            let new_slice: Arc<[AvailableModel]> =
                Arc::from(res.models.available_models.clone().into_boxed_slice());
            let _ = models_tx.send(new_slice);
        }

        Ok(res)
    }

    pub(super) async fn shutdown(&self) {
        self.cancel.cancel();
        let mut join_set = match self.tasks.lock() {
            Ok(mut g) => std::mem::take(&mut *g),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        // Closing stdin is normally enough. A wedged CLI can ignore EOF and
        // otherwise keep the child reaper (and the memory slot) alive forever.
        let drained = tokio::time::timeout(
            std::time::Duration::from_secs(liftgate_resource_budget::limits().worker_stop_secs),
            async { while join_set.join_next().await.is_some() {} },
        )
        .await;
        self.inner._job_guard.terminate_now();
        if drained.is_err() {
            join_set.shutdown().await;
        }
    }
}
