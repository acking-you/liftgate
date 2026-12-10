use std::path::{Path, PathBuf};

use liftgate_types::config::AutoUpdateTarget;
use uuid::Uuid;

use crate::{
    CommandInvocation, FallbackPlan, NodePackageManager, PackageManagerStep, plan_fallback,
    resolve_fallback_chain,
};

fn step(program: &str, args: &[&str]) -> PackageManagerStep {
    PackageManagerStep {
        program: PathBuf::from(program),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn homebrew_requires_verified_keg_link_or_exact_receipt_path_and_never_hijacks_node() {
    let mac_tools = |name: &str, _: &[PathBuf]| match name {
        "brew" => vec![
            PathBuf::from("/usr/local/bin/brew"),
            PathBuf::from("/opt/homebrew/bin/brew"),
        ],
        "npm" => vec![PathBuf::from("/opt/homebrew/bin/npm")],
        _ => Vec::new(),
    };

    for (target, bin_path, expected) in [
        (
            AutoUpdateTarget::Claude,
            "/opt/homebrew/Caskroom/claude-code/2.1.341/claude",
            step(
                "/opt/homebrew/bin/brew",
                &["upgrade", "--cask", "claude-code"],
            ),
        ),
        (
            AutoUpdateTarget::Codex,
            "/usr/local/Caskroom/codex/0.173.0/bin/codex",
            step("/usr/local/bin/brew", &["upgrade", "--cask", "codex"]),
        ),
        (
            AutoUpdateTarget::Opencode,
            "/opt/homebrew/Cellar/opencode/1.2.0/libexec/lib/node_modules/opencode-ai/bin/opencode",
            step(
                "/opt/homebrew/bin/brew",
                &["upgrade", "--formula", "opencode"],
            ),
        ),
        (
            AutoUpdateTarget::Pi,
            "/opt/homebrew/Cellar/pi-coding-agent/0.9.1/bin/pi",
            step(
                "/opt/homebrew/bin/brew",
                &["upgrade", "--formula", "pi-coding-agent"],
            ),
        ),
        (
            AutoUpdateTarget::Dsh,
            "/opt/homebrew/Cellar/deepseek-dsh/0.5.0/bin/dsh",
            step(
                "/opt/homebrew/bin/brew",
                &["upgrade", "--formula", "deepseek-dsh"],
            ),
        ),
    ] {
        let inv = CommandInvocation::new(Path::new(bin_path), &[]);
        assert!(matches!(
            plan_fallback(target, inv, mac_tools),
            FallbackPlan::Ready { .. }
        ));
        assert_eq!(
            resolve_fallback_chain(target, inv, mac_tools, |_, _| None),
            vec![expected]
        );
    }

    for (pkg_path, root) in [
        (
            "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js",
            "/opt/homebrew/lib/node_modules",
        ),
        (
            "/opt/homebrew/Cellar/node/23.6.0/lib/node_modules/@anthropic-ai/claude-code/cli.js",
            "/opt/homebrew/Cellar/node/23.6.0/lib/node_modules",
        ),
    ] {
        assert_eq!(
            resolve_fallback_chain(
                AutoUpdateTarget::Claude,
                CommandInvocation::new(Path::new(pkg_path), &[]),
                mac_tools,
                |m, _| (m == NodePackageManager::Npm).then(|| PathBuf::from(root)),
            ),
            vec![step(
                "/opt/homebrew/bin/npm",
                &["install", "-g", "@anthropic-ai/claude-code@latest"],
            )]
        );
    }

    // CR #3: Standalone `claude` in `/usr/local/bin` (or non-symlinked inside `<brew_prefix>/bin`)
    // coexisting with `/opt/homebrew/Caskroom/claude-code` is skipped unless linked into `Caskroom/`
    // or explicitly listed as an absolute artifact path in `INSTALL_RECEIPT.json`.
    let tmp = std::env::temp_dir().join(format!("lg-brew-pkg-test-{}", Uuid::new_v4()));
    let brew_prefix = tmp.join("opt-homebrew");
    let fake_brew = brew_prefix.join("bin").join("brew");
    let cask_meta = brew_prefix
        .join("Caskroom")
        .join("claude-code")
        .join(".metadata");
    let standalone_usr_local = tmp.join("usr-local").join("bin").join("claude");
    let standalone_in_brew_bin = brew_prefix.join("bin").join("claude");
    std::fs::create_dir_all(&cask_meta).unwrap();
    std::fs::create_dir_all(standalone_usr_local.parent().unwrap()).unwrap();
    std::fs::create_dir_all(fake_brew.parent().unwrap()).unwrap();
    std::fs::write(&fake_brew, b"#!/bin/sh\n").unwrap();
    std::fs::write(&standalone_usr_local, b"\xcf\xfa\xed\xfe").unwrap();
    std::fs::write(&standalone_in_brew_bin, b"\xcf\xfa\xed\xfe").unwrap();
    std::fs::write(
        cask_meta.join("INSTALL_RECEIPT.json"),
        r#"{"uninstall_artifacts":[{"binary":["claude"]}]}"#,
    )
    .unwrap();

    let custom_brew = |n: &str, _: &[PathBuf]| {
        (n == "brew")
            .then(|| fake_brew.clone())
            .into_iter()
            .collect()
    };
    let resolve_claude = |p: &Path| {
        resolve_fallback_chain(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(p, &[]),
            custom_brew,
            |_, _| None,
        )
    };
    assert!(resolve_claude(&standalone_usr_local).is_empty());
    assert!(resolve_claude(&standalone_in_brew_bin).is_empty());

    std::fs::write(
        cask_meta.join("INSTALL_RECEIPT.json"),
        format!(
            r#"{{"uninstall_artifacts":[{{"files":["{}"]}}]}}"#,
            standalone_usr_local.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    assert_eq!(
        resolve_claude(&standalone_usr_local),
        vec![PackageManagerStep {
            program: fake_brew.clone(),
            args: vec!["upgrade".into(), "--cask".into(), "claude-code".into()],
        }]
    );
    assert!(resolve_claude(&standalone_in_brew_bin).is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn homebrew_keg_never_falls_back_to_another_prefix() {
    let tmp = std::env::temp_dir().join(format!("lg-brew-owner-test-{}", Uuid::new_v4()));
    let other = tmp.join("other-prefix");
    let brew = other.join("bin/brew");
    let metadata = other.join("Caskroom/claude-code/.metadata");
    std::fs::create_dir_all(&metadata).unwrap();
    let owner = tmp.join("owner-prefix");
    let cask = owner.join("Caskroom/claude-code/1.0.0/claude");
    let formula = owner.join("Cellar/claude-code/1.0.0/bin/claude");
    let find_other_brew =
        |name: &str, _: &[PathBuf]| (name == "brew").then(|| brew.clone()).into_iter().collect();

    for program in [&cask, &formula] {
        // A stale receipt in the other prefix must not override the identified keg owner.
        std::fs::write(
            metadata.join("INSTALL_RECEIPT.json"),
            format!(
                r#"{{"artifact":"{}"}}"#,
                program.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        let invocation = CommandInvocation::new(program, &[]);
        assert!(matches!(
            plan_fallback(AutoUpdateTarget::Claude, invocation, find_other_brew),
            FallbackPlan::Ready { steps, .. } if steps.is_empty()
        ));
    }
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn node_ownership_covers_all_harnesses_and_probes_past_masking_system_npm() {
    let all_tools = |name: &str, _: &[PathBuf]| vec![PathBuf::from(format!("/usr/bin/{name}"))];
    let without = |missing: &'static str| {
        move |name: &str, _: &[PathBuf]| {
            if name == missing {
                Vec::new()
            } else {
                vec![PathBuf::from(format!("/usr/bin/{name}"))]
            }
        }
    };
    let linux_roots = |manager: NodePackageManager, _: &Path| match manager {
        NodePackageManager::Npm => Some(PathBuf::from("/home/user/.local/lib/node_modules")),
        NodePackageManager::Pnpm => Some(PathBuf::from(
            "/home/user/.local/share/pnpm/global/5/node_modules",
        )),
        NodePackageManager::Bun => {
            Some(PathBuf::from("/home/user/.bun/install/global/node_modules"))
        }
    };

    for (target, prog, expected_step) in [
        (
            AutoUpdateTarget::Claude,
            "/home/user/.local/lib/node_modules/@anthropic-ai/claude-code/cli.js",
            step(
                "/usr/bin/npm",
                &["install", "-g", "@anthropic-ai/claude-code@latest"],
            ),
        ),
        (
            AutoUpdateTarget::Codex,
            "/home/user/.local/share/pnpm/global/5/.pnpm/@openai+codex@0.173.0/node_modules/@openai/codex/bin/codex.js",
            step("/usr/bin/pnpm", &["add", "-g", "@openai/codex@latest"]),
        ),
        (
            AutoUpdateTarget::Codex,
            "/home/user/.local/lib/node_modules/@openai/codex-darwin-arm64/vendor/aarch64-apple-darwin/codex/codex",
            step("/usr/bin/npm", &["install", "-g", "@openai/codex@latest"]),
        ),
        (
            AutoUpdateTarget::Opencode,
            "/home/user/.local/lib/node_modules/opencode-ai/bin/opencode",
            step("/usr/bin/npm", &["install", "-g", "opencode-ai@latest"]),
        ),
        (
            AutoUpdateTarget::Opencode,
            "/home/user/.local/lib/node_modules/@opencode/cli/bin/opencode.cjs",
            step("/usr/bin/npm", &["install", "-g", "@opencode/cli@latest"]),
        ),
        (
            AutoUpdateTarget::Opencode,
            "/home/user/.local/lib/node_modules/@opencode/cli-darwin-arm64/bin/opencode",
            step("/usr/bin/npm", &["install", "-g", "@opencode/cli@latest"]),
        ),
        (
            AutoUpdateTarget::Opencode,
            "/home/user/.local/lib/node_modules/opencode-linux-x64/bin/opencode",
            step("/usr/bin/npm", &["install", "-g", "opencode-ai@latest"]),
        ),
        (
            AutoUpdateTarget::Omp,
            "/home/user/.bun/install/global/node_modules/.bun/@oh-my-pi+pi-coding-agent@18.15.0/node_modules/@oh-my-pi/pi-coding-agent/cli.js",
            step(
                "/usr/bin/bun",
                &["install", "-g", "@oh-my-pi/pi-coding-agent@latest"],
            ),
        ),
        (
            AutoUpdateTarget::Pi,
            "/home/user/.local/lib/node_modules/@mariozechner/pi-coding-agent/dist/cli.js",
            step(
                "/usr/bin/npm",
                &["install", "-g", "@mariozechner/pi-coding-agent@latest"],
            ),
        ),
        (
            AutoUpdateTarget::Pi,
            "/home/user/.local/lib/node_modules/@earendil-works/pi-coding-agent/dist/cli.js",
            step(
                "/usr/bin/npm",
                &["install", "-g", "@earendil-works/pi-coding-agent@latest"],
            ),
        ),
        (
            AutoUpdateTarget::Dsh,
            "/home/user/.bun/install/global/node_modules/@deepseek-ai/dsh/cli.js",
            step(
                "/usr/bin/bun",
                &["install", "-g", "@deepseek-ai/dsh@latest"],
            ),
        ),
    ] {
        let inv = CommandInvocation::new(Path::new(prog), &[]);
        assert_eq!(
            resolve_fallback_chain(target, inv, all_tools, linux_roots),
            vec![expected_step]
        );
    }

    // CR #1: System `/usr/bin/npm` ahead of `~/.nvm/.../bin/npm` reports a non-owning global
    // root; probing continues until `~/.nvm/.../bin/npm` matches and retains that executable.
    let two_npms = |name: &str, _: &[PathBuf]| {
        if name == "npm" {
            vec![
                PathBuf::from("/usr/bin/npm"),
                PathBuf::from("/home/user/.nvm/versions/node/v22/bin/npm"),
            ]
        } else {
            Vec::new()
        }
    };
    assert_eq!(
        resolve_fallback_chain(
            AutoUpdateTarget::Opencode,
            CommandInvocation::new(
                Path::new(
                    "/home/user/.nvm/versions/node/v22/lib/node_modules/@opencode/cli/bin/opencode.cjs"
                ),
                &[],
            ),
            two_npms,
            |_, tool| {
                if tool == Path::new("/usr/bin/npm") {
                    Some(PathBuf::from("/usr/lib/node_modules"))
                } else {
                    Some(PathBuf::from(
                        "/home/user/.nvm/versions/node/v22/lib/node_modules",
                    ))
                }
            },
        ),
        vec![step(
            "/home/user/.nvm/versions/node/v22/bin/npm",
            &["install", "-g", "@opencode/cli@latest"],
        )]
    );

    let win_args = [PathBuf::from(
        r"C:\Users\dev\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js",
    )];
    assert_eq!(
        resolve_fallback_chain(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(Path::new(r"C:\Program Files\nodejs\node.exe"), &win_args),
            all_tools,
            |m, _| {
                (m == NodePackageManager::Npm)
                    .then(|| PathBuf::from(r"C:\Users\dev\AppData\Roaming\npm\node_modules"))
            },
        ),
        vec![step(
            "/usr/bin/npm",
            &["install", "-g", "@anthropic-ai/claude-code@latest"]
        )]
    );

    for (target, prog, missing) in [
        (
            AutoUpdateTarget::Claude,
            "/opt/homebrew/Cellar/claude-code/2.1.334/bin/claude",
            "brew",
        ),
        (
            AutoUpdateTarget::Claude,
            "/home/user/.local/lib/node_modules/@anthropic-ai/claude-code/cli.js",
            "npm",
        ),
        (
            AutoUpdateTarget::Codex,
            "/home/user/.local/share/pnpm/global/5/.pnpm/@openai+codex@0.173.0/node_modules/@openai/codex/bin/codex.js",
            "pnpm",
        ),
        (
            AutoUpdateTarget::Dsh,
            "/home/user/.bun/install/global/node_modules/@deepseek-ai/dsh/cli.js",
            "bun",
        ),
    ] {
        assert!(
            resolve_fallback_chain(
                target,
                CommandInvocation::new(Path::new(prog), &[]),
                without(missing),
                linux_roots,
            )
            .is_empty()
        );
    }

    for (target, prog) in [
        (
            AutoUpdateTarget::Claude,
            "/home/user/.local/share/claude/versions/2.1.334/claude",
        ),
        (
            AutoUpdateTarget::Opencode,
            "/home/user/.opencode/bin/opencode",
        ),
        (
            AutoUpdateTarget::Claude,
            "/home/user/.nvm/versions/node/v20/lib/node_modules/@anthropic-ai/claude-code/cli.js",
        ),
        (
            AutoUpdateTarget::Claude,
            "/home/user/workspace/project/node_modules/@anthropic-ai/claude-code/cli.js",
        ),
        (
            AutoUpdateTarget::Claude,
            "/home/user/workspace/project/node_modules/.pnpm/@anthropic-ai+claude-code@2.1.334/node_modules/@anthropic-ai/claude-code/cli.js",
        ),
        (
            AutoUpdateTarget::Claude,
            "/home/user/workspace/project/node_modules/.bun/@anthropic-ai+claude-code@2.1.334/node_modules/@anthropic-ai/claude-code/cli.js",
        ),
    ] {
        assert!(
            resolve_fallback_chain(
                target,
                CommandInvocation::new(Path::new(prog), &[]),
                all_tools,
                linux_roots,
            )
            .is_empty()
        );
    }
}

#[test]
fn shims_and_bun_launchers_require_verified_package_mapping_when_variants_coexist() {
    let tmp = std::env::temp_dir().join(format!("lg-pm-shim-test-{}", Uuid::new_v4()));
    let pnpm_home = tmp.join("pnpm-home");
    let pnpm_global_nm = pnpm_home.join("global").join("5").join("node_modules");
    let local_bin = tmp.join("project").join("node_modules").join(".bin");
    let bun_home = tmp.join("bun-home");
    let bun_bin = bun_home.join("bin");
    let bun_global_nm = bun_home.join("install").join("global").join("node_modules");
    std::fs::create_dir_all(&pnpm_global_nm).unwrap();
    std::fs::create_dir_all(&local_bin).unwrap();
    std::fs::create_dir_all(&bun_bin).unwrap();
    std::fs::create_dir_all(bun_global_nm.join("@earendil-works/pi-coding-agent/dist")).unwrap();
    std::fs::create_dir_all(bun_global_nm.join("@mariozechner/pi-coding-agent/dist")).unwrap();

    let unix_shim = pnpm_home.join("claude");
    std::fs::write(
        &unix_shim,
        concat!(
            "#!/bin/sh\n",
            "basedir=$(dirname \"$(echo \"$0\" | sed -e 's,\\\\,/,g')\")\n",
            "export NODE_PATH=\"/tmp/fake/.pnpm/node_modules/@anthropic-ai/claude-code/node_modules\"\n",
            "exec node \"$basedir/global/5/node_modules/@anthropic-ai/claude-code/cli.js\" \"$@\"\n",
        ),
    )
    .unwrap();

    let win_cmd_shim = pnpm_home.join("claude.cmd");
    std::fs::write(
        &win_cmd_shim,
        concat!(
            "@SETLOCAL\r\n",
            "@SET \"NODE_PATH=C:\\pnpm\\global\\5\\.pnpm\\node_modules\"\r\n",
            "\"%~dp0\\node.exe\"  \"%~dp0\\global\\5\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n",
        ),
    )
    .unwrap();

    let win_ps1_shim = pnpm_home.join("claude.ps1");
    std::fs::write(
        &win_ps1_shim,
        concat!(
            "$basedir=Split-Path $MyInvocation.MyCommand.Definition -Parent\n",
            "& \"node$exe\"  \"$basedir/global/5/node_modules/@anthropic-ai/claude-code/cli.js\" $args\n",
        ),
    )
    .unwrap();

    let single_quoted_pi_shim = pnpm_home.join("pi");
    std::fs::write(
        &single_quoted_pi_shim,
        "#!/bin/sh\nexec node '$basedir/global/5/.pnpm/@earendil-works+pi-coding-agent@1.9.0/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js' \"$@\"\n",
    )
    .unwrap();

    let local_shim = local_bin.join("claude");
    std::fs::write(
        &local_shim,
        "#!/bin/sh\nexec node \"$basedir/../@anthropic-ai/claude-code/cli.js\" \"$@\"\n",
    )
    .unwrap();

    let all_tools = |name: &str, _: &[PathBuf]| vec![PathBuf::from(format!("/usr/bin/{name}"))];
    let roots = |manager: NodePackageManager, _: &Path| match manager {
        NodePackageManager::Pnpm => Some(pnpm_global_nm.clone()),
        NodePackageManager::Bun => Some(bun_global_nm.clone()),
        NodePackageManager::Npm => None,
    };
    let expected_pnpm = vec![step(
        "/usr/bin/pnpm",
        &["add", "-g", "@anthropic-ai/claude-code@latest"],
    )];
    let resolve_inv = |target, prog: &Path, args: &[PathBuf]| {
        resolve_fallback_chain(target, CommandInvocation::new(prog, args), all_tools, roots)
    };

    let cmd_args = [PathBuf::from("/d"), PathBuf::from("/c"), win_cmd_shim];
    let ps1_args = [PathBuf::from("-File"), win_ps1_shim];
    assert_eq!(
        resolve_inv(AutoUpdateTarget::Claude, &unix_shim, &[]),
        expected_pnpm
    );
    assert_eq!(
        resolve_inv(
            AutoUpdateTarget::Claude,
            Path::new(r"C:\Windows\System32\cmd.exe"),
            &cmd_args
        ),
        expected_pnpm
    );
    assert_eq!(
        resolve_inv(
            AutoUpdateTarget::Claude,
            Path::new("powershell.exe"),
            &ps1_args
        ),
        expected_pnpm
    );
    assert_eq!(
        resolve_inv(AutoUpdateTarget::Pi, &single_quoted_pi_shim, &[]),
        vec![step(
            "/usr/bin/pnpm",
            &["add", "-g", "@earendil-works/pi-coding-agent@latest"]
        )]
    );
    assert!(resolve_inv(AutoUpdateTarget::Claude, &local_shim, &[]).is_empty());

    // CR #2: Both Pi variants coexist in Bun's global root. A Windows `<exe>.bunx` UTF-16LE
    // sidecar (`[WSTR:bin_path][u16 '"'][u16 0]`) pointing to the legacy `@mariozechner` variant
    // upgrades `@mariozechner/pi-coding-agent@latest` (never picking the first spec entry),
    // whereas an unmapped standalone binary in `~/.bun/bin` skips fallback completely.
    let parsed = NodePackageManager::Bun
        .parse_global_root_stdout(&format!(
            "bun notice\n{} node_modules (2 installed)\n",
            bun_home.join("install").join("global").display()
        ))
        .unwrap();
    assert_eq!(parsed, bun_global_nm);

    let win_pi_exe = bun_bin.join("pi.exe");
    std::fs::write(&win_pi_exe, b"MZ").unwrap();
    let rel_wstr = r"install\global\node_modules\@mariozechner\pi-coding-agent\dist\cli.js";
    let bunx_bytes: Vec<u8> = rel_wstr
        .encode_utf16()
        .chain([u16::from(b'"'), 0u16, 5478u16 << 3])
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(bun_bin.join("pi.bunx"), &bunx_bytes).unwrap();

    assert_eq!(
        resolve_inv(AutoUpdateTarget::Pi, &win_pi_exe, &[]),
        vec![step(
            "/usr/bin/bun",
            &["install", "-g", "@mariozechner/pi-coding-agent@latest"]
        )]
    );

    #[cfg(unix)]
    {
        let unix_pi_link = bun_bin.join("pi-legacy");
        std::os::unix::fs::symlink(
            "../install/global/node_modules/@mariozechner/pi-coding-agent/dist/cli.js",
            &unix_pi_link,
        )
        .unwrap();
        assert_eq!(
            resolve_inv(AutoUpdateTarget::Pi, &unix_pi_link, &[]),
            vec![step(
                "/usr/bin/bun",
                &["install", "-g", "@mariozechner/pi-coding-agent@latest"]
            )]
        );
    }

    let unmapped_bun_bin = bun_bin.join("pi-standalone");
    std::fs::write(&unmapped_bun_bin, b"\xcf\xfa\xed\xfe").unwrap();
    assert!(resolve_inv(AutoUpdateTarget::Pi, &unmapped_bun_bin, &[]).is_empty());
    assert_eq!(NodePackageManager::Bun.parse_global_root_stdout(""), None);
    assert_eq!(
        NodePackageManager::Bun.parse_global_root_stdout("error: No package.json was found"),
        None
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
