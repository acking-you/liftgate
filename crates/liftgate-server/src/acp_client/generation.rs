use super::*;
use liftgate_provider_instances::{AgyHome, prepare};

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
            .map_err(|source| AcpError::SpawnProcess {
                path: self.cfg.binary_path.clone(),
                source,
            })?;
        LiveAcpGeneration::start(id, &self.cfg, slot).await
    }
}

impl LiveAcpGeneration {
    /// `agy` with its environment and the folder of its sessions ready, and `home` too.
    pub(super) async fn prepare(
        cfg: &LiveAcpConfig,
        home: Option<AgyHome>,
    ) -> Result<std::process::Command, AcpError> {
        let mut agy = std::process::Command::new(&cfg.binary_path);
        configure_acp_std_child_env(&mut agy, cfg.agy_proxy.as_ref());
        let folder = cfg.folder.clone();
        // Off the async workers: on macOS this unlocks the home's own keychain, which a restart
        // locks, and a new `agy` first has to show that it takes the folder's agents.
        tokio::task::spawn_blocking(move || {
            prepare(&mut agy, home.as_ref(), folder.as_ref()).map(|()| agy)
        })
        .await
        .map_err(|join| AcpError::SpawnProcess {
            path: cfg.binary_path.clone(),
            source: std::io::Error::other(join),
        })?
        .map_err(|source| AcpError::NotIsolated {
            path: cfg.binary_path.clone(),
            source,
        })
    }

    pub(super) async fn start(
        id: u64,
        cfg: &LiveAcpConfig,
        slot: WorkerPermit,
    ) -> Result<Self, AcpError> {
        let canonical_cwd = canonicalize_or_keep(&cfg.session_cwd);
        let cwd_str: Arc<str> = Arc::from(canonical_cwd.to_string_lossy().as_ref());
        let mut cmd = Command::from(Self::prepare(cfg, cfg.home.clone()).await?);
        cmd.arg("acp");
        // The front process and its worker each load a Go runtime. In a small
        // budget, let the official CLI serve the single admitted turn directly.
        let policy = liftgate_resource_budget::limits();
        if policy.process_per_session {
            cmd.arg("--process-per-session");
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
        }));
        if let Some(folder) = &cfg.folder {
            // Last, so that no argument of the instance replaces them.
            cmd.args(folder.session_args(cfg.client_workspace));
        }
        cmd.current_dir(&canonical_cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.env(NO_WORKFLOWS.0, NO_WORKFLOWS.1);
        configure_command_group(&mut cmd);

        let mut child = crate::job::spawn_group(cmd).map_err(|source| AcpError::SpawnProcess {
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
        // Separate from the normal abort queue so outstanding creates cannot
        // consume the capacity needed to retire existing sessions.
        let (unclaimed_tx, unclaimed_rx) = mpsc::channel(cap);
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
            unclaimed_tx,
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
            tasks.spawn(run_abort_worker(
                abort_inner,
                abort_rx,
                unclaimed_rx,
                abort_cancel,
            ));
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
