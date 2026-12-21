use super::*;

/// Best-effort startup cleanup for Windows `.old-upgrade` backup files left behind by
/// a previous in-place self-upgrade after the old process exited.
pub fn sweep_stale_backups() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    sweep_stale_backups_for(&exe);
}

pub(super) fn sweep_stale_backups_for(exe: &Path) {
    let (Some(dir), Some(base)) = (exe.parent(), exe.file_name().and_then(OsStr::to_str)) else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let backup = format!("{base}{BACKUP_MARKER}");
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(suffix) = name.to_str().and_then(|n| n.strip_prefix(&backup))
            && (suffix.is_empty()
                || suffix
                    .strip_prefix('.')
                    .and_then(|s| s.split_once('.'))
                    .is_some_and(|(pid, id)| {
                        pid.parse::<u32>().is_ok() && Uuid::try_parse(id).is_ok()
                    }))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Returns the packaged bundle description when `current_exe` is running from inside a
/// read-only or code-signed desktop bundle (such as a Linux AppImage mount or macOS `.app`)
/// where raw-binary in-place replacement would fail or corrupt the bundle.
#[must_use]
pub fn detect_packaged_bundle_kind(current_exe: &Path) -> Option<&'static str> {
    detect_packaged_bundle_kind_with_env(
        current_exe,
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
    )
}

pub(super) fn detect_packaged_bundle_kind_with_env(
    current_exe: &Path,
    appimage: Option<&OsStr>,
    appdir: Option<&OsStr>,
) -> Option<&'static str> {
    let normalized = current_exe.to_string_lossy().replace('\\', "/");
    for segment in normalized.split('/') {
        if segment.starts_with(".mount_") || segment.starts_with("appimage_extracted_") {
            return Some("an AppImage runtime mount");
        }
    }

    if let Some(raw_appdir) = appdir.filter(|v| !v.is_empty()) {
        let appdir_path = Path::new(raw_appdir);
        if current_exe.starts_with(appdir_path) {
            return Some("an AppImage runtime mount");
        }
        if let (Ok(canon_exe), Ok(canon_dir)) =
            (fs::canonicalize(current_exe), fs::canonicalize(appdir_path))
            && canon_exe.starts_with(&canon_dir)
        {
            return Some("an AppImage runtime mount");
        }
    }

    if let Some(raw_appimage) = appimage.filter(|v| !v.is_empty()) {
        let outer = Path::new(raw_appimage);
        if current_exe != outer && normalized.contains("/usr/bin/") {
            return Some("an AppImage runtime mount");
        }
    }

    if let Some(macos_dir) = current_exe.parent()
        && macos_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("MacOS"))
        && let Some(contents_dir) = macos_dir.parent()
        && contents_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
        && let Some(bundle_dir) = contents_dir.parent()
        && bundle_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            })
    {
        return Some("a signed macOS .app bundle");
    }

    None
}

/// A release resolved for a particular executable. Checking never modifies the installation.
pub struct Release<'a> {
    pub outcome: UpgradeOutcome,
    pub should_install: bool,
    product: Product,
    exe: &'a Path,
    proxy: Option<&'a str>,
    checksums_url: String,
}

impl Product {
    pub async fn check<'a>(
        self,
        args: &UpgradeArgs,
        current_exe: &'a Path,
        proxy_str: Option<&'a str>,
        progress_tx: Option<&watch::Sender<TransferProgress>>,
    ) -> Result<Release<'a>, Error> {
        validate_repo_slug(&args.repo)?;
        let requested_tag = match args
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(normalize_tag_input(raw)?),
            None => None,
        };
        let desired_target = args
            .target
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(COMPILE_TARGET);
        validate_target_triple(desired_target)?;
        if !args.check
            && let Some(bundle_kind) = detect_packaged_bundle_kind(current_exe)
        {
            let release_url = match &requested_tag {
                Some(tag) => format!("https://github.com/{}/releases/tag/{tag}", args.repo.trim()),
                None => format!("https://github.com/{}/releases", args.repo.trim()),
            };
            return Err(Error::PackagedBundle {
                bundle_kind,
                exe_path: current_exe.to_path_buf(),
                release_url,
            });
        }

        emit_progress(
            progress_tx,
            TransferProgress::checking(format!("Querying GitHub Releases ({})…", args.repo)),
        );
        let plan = resolve_release_plan(
            self,
            &args.repo,
            requested_tag.as_deref(),
            desired_target,
            proxy_str,
            args.base_url.as_deref(),
        )
        .await?;

        let target_ver_str = plan
            .tag
            .strip_prefix('v')
            .or_else(|| plan.tag.strip_prefix('V'))
            .unwrap_or(&plan.tag)
            .to_owned();
        let current_sem = SemVer::parse(CURRENT_VERSION_RAW);
        let target_sem = SemVer::parse(&plan.tag);

        let cmp = match (&current_sem, &target_sem) {
            (Some(cur), Some(tgt)) => cur.cmp(tgt),
            _ if CURRENT_VERSION_RAW == target_ver_str => Ordering::Equal,
            _ => Ordering::Less,
        };
        let update_available = cmp == Ordering::Less;

        let status = match cmp {
            Ordering::Less => "update_available",
            Ordering::Equal => "up_to_date",
            Ordering::Greater => "ahead_of_release",
        };
        let outcome = UpgradeOutcome {
            status,
            current_version: CURRENT_VERSION_RAW.to_owned(),
            target_version: target_ver_str,
            tag: plan.tag,
            update_available,
            upgraded: false,
            target_triple: plan.target_triple,
            archive_name: plan.archive_name,
            archive_url: plan.archive_url,
            archive_size_bytes: plan.archive_size,
            sha256: plan.api_sha256,
            release_url: plan.release_url,
            published_at: plan.published_at,
            installed_binaries: Vec::new(),
            daemon_restarted: false,
            repo: plan.repo,
            release_title: plan.release_title,
            prerelease: plan.prerelease,
            notes_excerpt: plan.notes_excerpt,
        };
        Ok(Release {
            outcome,
            product: self,
            exe: current_exe,
            proxy: proxy_str,
            checksums_url: plan.checksums_url,
            should_install: !args.check
                && (args.force
                    || update_available
                    || (cmp == Ordering::Greater && requested_tag.is_some())),
        })
    }
}

pub struct Staged {
    stage: StageDirGuard,
    targets: Vec<(PathBuf, PathBuf)>,
    outcome: UpgradeOutcome,
}

impl Release<'_> {
    /// Verify the manifest, digest, executable and install targets before the caller stops a service.
    pub async fn stage(
        self,
        base: &Path,
        progress_tx: Option<&watch::Sender<TransferProgress>>,
    ) -> Result<Staged, Error> {
        let stage = StageDirGuard::create(base)?;
        let mut plan = self.outcome;
        let proxy_str = self.proxy;
        let report = |state, message: String| {
            emit_progress(
                progress_tx,
                TransferProgress::stage(
                    state,
                    message,
                    Some(plan.archive_name.clone()),
                    Some(plan.tag.clone()),
                ),
            )
        };
        report(
            TransferStage::Checking,
            format!("Fetching SHA256SUMS for {}…", plan.tag),
        );
        let sums_bytes = fetch_bytes_bounded(
            &self.checksums_url,
            MAX_METADATA_BYTES,
            FETCH_METADATA_TIMEOUT,
            proxy_str,
            false,
        )
        .await?;
        let sums_text = String::from_utf8_lossy(&sums_bytes);
        let expected_sha256 =
            lookup_sha256_in_sums(&sums_text, &plan.archive_name).ok_or_else(|| {
                Error::Archive {
                    asset: plan.archive_name.clone(),
                    source: ArchiveError::MissingChecksumEntry {
                        tag: plan.tag.clone(),
                        asset: plan.archive_name.clone(),
                    },
                }
            })?;

        if let Some(api_digest) = &plan.sha256
            && !api_digest.eq_ignore_ascii_case(&expected_sha256)
        {
            return Err(Error::ChecksumMismatch {
                asset: plan.archive_name.clone(),
                expected: expected_sha256,
                actual: api_digest.clone(),
            });
        }

        let archive_path = stage.path.join(&plan.archive_name);
        let dl_ctx = progress_tx.map(|tx| DownloadProgressContext {
            tx,
            asset_name: plan.archive_name.clone(),
            target_version: Some(plan.tag.clone()),
            known_total_bytes: plan.archive_size_bytes,
        });
        download_url_to_path_with_progress(
            &plan.archive_url,
            &archive_path,
            MAX_ARCHIVE_BYTES,
            FETCH_ARCHIVE_TIMEOUT,
            proxy_str,
            dl_ctx.as_ref(),
        )
        .await?;

        report(
            TransferStage::Verifying,
            format!("Verifying SHA-256 checksum of {}…", plan.archive_name),
        );
        let actual_sha256 = compute_file_sha256(&archive_path)?;
        if !actual_sha256.eq_ignore_ascii_case(&expected_sha256) {
            return Err(Error::ChecksumMismatch {
                asset: plan.archive_name.clone(),
                expected: expected_sha256,
                actual: actual_sha256,
            });
        }

        report(
            TransferStage::Extracting,
            format!("Unpacking release binaries from {}…", plan.archive_name),
        );
        let unpacked =
            unpack_release_binaries(&archive_path, &plan.archive_name, &stage.path, self.product)?;
        if plan.target_triple == COMPILE_TARGET {
            report(
                TransferStage::Testing,
                "Running `--version` smoke check on staged binaries…".to_string(),
            );
            smoke_check_staged_binary(&unpacked[0]).await?;
        }

        let targets = plan_install_targets(self.exe, &unpacked);
        verify_install_targets_writable(&targets)?;
        report(
            TransferStage::Installing,
            format!("Installing {}…", plan.tag),
        );
        plan.sha256 = Some(actual_sha256);
        Ok(Staged {
            stage,
            targets,
            outcome: plan,
        })
    }
}

impl Staged {
    pub fn executable(&self) -> &Path {
        self.targets
            .iter()
            .find(|(_, dest)| {
                dest.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case("liftgate"))
            })
            .unwrap_or(&self.targets[0])
            .1
            .as_path()
    }

    /// Commit all replacements, restoring earlier targets if a later one fails.
    pub fn install(mut self) -> Result<UpgradeOutcome, Error> {
        let mut rollback: Vec<(Option<PathBuf>, &Path)> = Vec::with_capacity(self.targets.len());
        for (idx, (src, dest)) in self.targets.iter().enumerate() {
            let backup = self.stage.path.join(format!("rollback-{idx}"));
            let existed = dest.is_file();
            if existed && idx + 1 < self.targets.len() {
                copy_executable_with_sync(dest, &backup).map_err(|source| Error::StateIo {
                    path: backup.clone(),
                    source,
                })?;
            }
            if let Err(err) = replace_executable_atomic(src, dest) {
                for (saved, path) in rollback.iter().rev() {
                    if let Some(file) = saved {
                        let _ = replace_executable_atomic(file, path);
                    } else {
                        let _ = fs::remove_file(path);
                    }
                }
                return Err(err);
            }
            rollback.push((existed.then_some(backup), dest.as_path()));
            self.outcome
                .installed_binaries
                .push(dest.display().to_string());
        }
        self.outcome.status = "upgraded";
        self.outcome.upgraded = true;
        self.outcome.update_available = true;
        Ok(self.outcome)
    }
}
