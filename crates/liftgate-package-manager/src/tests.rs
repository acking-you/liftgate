use std::path::{Path, PathBuf};

use liftgate_types::config::AutoUpdateTarget;
use uuid::Uuid;

use crate::{
    CommandInvocation, NodePackageManager, PackageManagerStep, parse_bun_global_root_from_pm_ls,
    plan_node_root_probes, resolve_fallback_chain_for_platform,
};

fn step(program: &str, args: &[&str]) -> PackageManagerStep {
    PackageManagerStep {
        program: PathBuf::from(program),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn macos_homebrew_resolves_formulae_casks_taps_and_intel_prefixes_without_hijacking_node() {
    let mac_tools = |name: &str| match name {
        "brew" => Some(PathBuf::from("/opt/homebrew/bin/brew")),
        "npm" => Some(PathBuf::from("/opt/homebrew/bin/npm")),
        "pnpm" => Some(PathBuf::from("/opt/homebrew/bin/pnpm")),
        "bun" => Some(PathBuf::from("/opt/homebrew/bin/bun")),
        _ => None,
    };
    let brew_node_roots = |manager: NodePackageManager, _: &Path| {
        (manager == NodePackageManager::Npm)
            .then(|| PathBuf::from("/opt/homebrew/lib/node_modules"))
    };

    // 1. Apple Silicon Caskroom installs (`claude-code`, `codex`) emit `brew upgrade --cask <token>`.
    for (target, bin_path, cask_token) in [
        (
            AutoUpdateTarget::Claude,
            "/opt/homebrew/Caskroom/claude-code/2.1.341/claude",
            "claude-code",
        ),
        (
            AutoUpdateTarget::Codex,
            "/opt/homebrew/Caskroom/codex/0.173.0/bin/codex",
            "codex",
        ),
    ] {
        let inv = CommandInvocation::new(Path::new(bin_path), &[]);
        assert!(plan_node_root_probes(target, inv).candidates().is_empty());
        assert_eq!(
            resolve_fallback_chain_for_platform(target, inv, true, mac_tools, brew_node_roots),
            vec![step(
                "/opt/homebrew/bin/brew",
                &["upgrade", "--cask", cask_token]
            )]
        );
    }

    // 2. Cellar Formula installs (including Node-backed `libexec/lib/node_modules/...` formulae
    //    and custom tap formulae for `omp`/`pi`/`dsh`) emit `brew upgrade --formula <name>`.
    for (target, bin_path, formula_name) in [
        (
            AutoUpdateTarget::Opencode,
            "/opt/homebrew/Cellar/opencode/1.2.0/libexec/lib/node_modules/opencode-ai/bin/opencode",
            "opencode",
        ),
        (
            AutoUpdateTarget::Pi,
            "/opt/homebrew/Cellar/pi-coding-agent/0.9.1/bin/pi",
            "pi-coding-agent",
        ),
        (
            AutoUpdateTarget::Dsh,
            "/opt/homebrew/Cellar/deepseek-dsh/0.5.0/bin/dsh",
            "deepseek-dsh",
        ),
    ] {
        let inv = CommandInvocation::new(Path::new(bin_path), &[]);
        assert!(plan_node_root_probes(target, inv).candidates().is_empty());
        assert_eq!(
            resolve_fallback_chain_for_platform(target, inv, true, mac_tools, brew_node_roots),
            vec![step(
                "/opt/homebrew/bin/brew",
                &["upgrade", "--formula", formula_name]
            )]
        );
    }

    // 3. Global npm packages installed under Homebrew's Node runtime (`/opt/homebrew/lib/node_modules`
    //    or `/opt/homebrew/Cellar/node/23.6.0/lib/node_modules`) MUST route to `npm`, NOT `brew`.
    for brew_node_pkg in [
        "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js",
        "/opt/homebrew/Cellar/node/23.6.0/lib/node_modules/@anthropic-ai/claude-code/cli.js",
    ] {
        let inv = CommandInvocation::new(Path::new(brew_node_pkg), &[]);
        assert_eq!(
            resolve_fallback_chain_for_platform(
                AutoUpdateTarget::Claude,
                inv,
                true,
                mac_tools,
                |_, _| Some(PathBuf::from(
                    "/opt/homebrew/Cellar/node/23.6.0/lib/node_modules"
                )),
            ),
            if brew_node_pkg.contains("/Cellar/node/") {
                vec![step(
                    "/opt/homebrew/bin/npm",
                    &["install", "-g", "@anthropic-ai/claude-code@latest"],
                )]
            } else {
                Vec::new()
            }
        );
    }
    let inv = CommandInvocation::new(
        Path::new("/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js"),
        &[],
    );
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            inv,
            true,
            mac_tools,
            brew_node_roots,
        ),
        vec![step(
            "/opt/homebrew/bin/npm",
            &["install", "-g", "@anthropic-ai/claude-code@latest"]
        )]
    );

    // 4. Deterministic Intel-style prefix (`Cellar/` present on disk vs virtual prefix) and
    //    Apple Silicon `.pkg` cask placing `/usr/local/bin/claude` with `Caskroom/claude-code`.
    let virtual_intel_tools =
        |name: &str| (name == "brew").then(|| PathBuf::from("/virtual-intel/usr/local/bin/brew"));
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Codex,
            CommandInvocation::new(Path::new("/virtual-intel/usr/local/bin/codex"), &[]),
            true,
            virtual_intel_tools,
            |_, _| None,
        ),
        vec![step(
            "/virtual-intel/usr/local/bin/brew",
            &["upgrade", "codex"]
        )]
    );
    // Bare `dsh` in a shared prefix never guesses Homebrew Core's unrelated Distributed Shell formula.
    assert!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Dsh,
            CommandInvocation::new(Path::new("/virtual-intel/usr/local/bin/dsh"), &[]),
            true,
            virtual_intel_tools,
            |_, _| None,
        )
        .is_empty()
    );

    let tmp = std::env::temp_dir().join(format!("lg-brew-pkg-test-{}", Uuid::new_v4()));
    let intel_prefix = tmp.join("intel-usr-local");
    let intel_brew = intel_prefix.join("bin").join("brew");
    std::fs::create_dir_all(intel_prefix.join("bin")).unwrap();
    std::fs::create_dir_all(intel_prefix.join("Cellar")).unwrap();
    std::fs::write(&intel_brew, b"#!/bin/sh\n").unwrap();
    let on_disk_intel_brew = |name: &str| (name == "brew").then(|| intel_brew.clone());

    // Standalone binary placed in an active Homebrew `/usr/local/bin` without a `Caskroom`/`Cellar`
    // receipt is NOT hijacked by `brew`, whereas an installed `Caskroom/codex` or `Cellar/opencode-v2`
    // receipt resolves to the exact Homebrew kind and formula/cask name.
    assert!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Codex,
            CommandInvocation::new(&intel_prefix.join("bin").join("codex"), &[]),
            true,
            on_disk_intel_brew,
            |_, _| None,
        )
        .is_empty()
    );
    std::fs::create_dir_all(intel_prefix.join("Caskroom").join("codex")).unwrap();
    std::fs::create_dir_all(intel_prefix.join("Cellar").join("opencode-v2")).unwrap();
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Codex,
            CommandInvocation::new(&intel_prefix.join("bin").join("codex"), &[]),
            true,
            on_disk_intel_brew,
            |_, _| None,
        ),
        vec![PackageManagerStep {
            program: intel_brew.clone(),
            args: vec![
                "upgrade".to_owned(),
                "--cask".to_owned(),
                "codex".to_owned(),
            ],
        }]
    );
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Opencode,
            CommandInvocation::new(&intel_prefix.join("bin").join("opencode"), &[]),
            true,
            on_disk_intel_brew,
            |_, _| None,
        ),
        vec![PackageManagerStep {
            program: intel_brew.clone(),
            args: vec![
                "upgrade".to_owned(),
                "--formula".to_owned(),
                "opencode-v2".to_owned(),
            ],
        }]
    );

    let fake_brew = tmp.join("opt-brew").join("bin").join("brew");
    let cask_dir = tmp.join("opt-brew").join("Caskroom").join("claude-code");
    std::fs::create_dir_all(fake_brew.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&cask_dir).unwrap();
    std::fs::write(&fake_brew, b"#!/bin/sh\n").unwrap();
    let custom_brew = |name: &str| (name == "brew").then(|| fake_brew.clone());

    // macOS `.pkg` binary in `/usr/local/bin/claude` backed by `Caskroom/claude-code` upgrades via cask,
    // while standalone native `~/.local/share/claude/versions/...` is untouched.
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(Path::new("/usr/local/bin/claude"), &[]),
            true,
            custom_brew,
            |_, _| None,
        ),
        vec![PackageManagerStep {
            program: fake_brew.clone(),
            args: vec![
                "upgrade".to_owned(),
                "--cask".to_owned(),
                "claude-code".to_owned(),
            ],
        }]
    );
    assert!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(
                Path::new("/Users/dev/.local/share/claude/versions/2.1.341"),
                &[],
            ),
            true,
            custom_brew,
            |_, _| None,
        )
        .is_empty()
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn node_ownership_covers_all_six_harnesses_and_rejects_unowned_or_missing_managers() {
    let all_tools = |name: &str| Some(PathBuf::from(format!("/usr/bin/{name}")));
    let without = |missing: &'static str| {
        move |name: &str| (name != missing).then(|| PathBuf::from(format!("/usr/bin/{name}")))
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

    // Positive controls across all 6 coding harnesses (`Claude`, `Codex`, `Opencode`, `Omp`, `Pi`, `Dsh`),
    // including `pnpm` v5 sibling `.pnpm/` store and Windows `node.exe <script>` prefix args.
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
            resolve_fallback_chain_for_platform(target, inv, false, all_tools, linux_roots),
            vec![expected_step]
        );
    }

    let win_args = [PathBuf::from(
        r"C:\Users\dev\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js",
    )];
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(Path::new(r"C:\Program Files\nodejs\node.exe"), &win_args),
            false,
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

    // Missing owning manager never falls through to a different manager.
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
            resolve_fallback_chain_for_platform(
                target,
                CommandInvocation::new(Path::new(prog), &[]),
                true,
                without(missing),
                linux_roots,
            )
            .is_empty()
        );
    }

    // Native binaries, project-local installs, prefix mismatches, and unresolvable global roots skip fallback.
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
            resolve_fallback_chain_for_platform(
                target,
                CommandInvocation::new(Path::new(prog), &[]),
                false,
                all_tools,
                linux_roots,
            )
            .is_empty()
        );
    }
}

#[test]
fn unwraps_pnpm_and_windows_cmd_shims_and_bun_global_dir_independently_of_bin_dir() {
    let tmp = std::env::temp_dir().join(format!("lg-pm-shim-test-{}", Uuid::new_v4()));
    let pnpm_home = tmp.join("pnpm-home");
    let pnpm_global_nm = pnpm_home.join("global").join("5").join("node_modules");
    let local_bin = tmp.join("project").join("node_modules").join(".bin");
    let bun_global_nm = tmp.join("bun-custom-global").join("node_modules");
    let scoop_bun_bin = tmp.join("scoop-bun").join("bin");
    std::fs::create_dir_all(&pnpm_global_nm).unwrap();
    std::fs::create_dir_all(&local_bin).unwrap();
    std::fs::create_dir_all(bun_global_nm.join("@oh-my-pi/pi-coding-agent")).unwrap();
    std::fs::create_dir_all(bun_global_nm.join("@openai/codex")).unwrap();
    std::fs::create_dir_all(&scoop_bun_bin).unwrap();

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

    let all_tools = |name: &str| Some(PathBuf::from(format!("/usr/bin/{name}")));
    let roots = |manager: NodePackageManager, _: &Path| match manager {
        NodePackageManager::Pnpm => Some(pnpm_global_nm.clone()),
        NodePackageManager::Bun => Some(bun_global_nm.clone()),
        NodePackageManager::Npm => None,
    };
    let expected_pnpm = vec![step(
        "/usr/bin/pnpm",
        &["add", "-g", "@anthropic-ai/claude-code@latest"],
    )];

    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(&unix_shim, &[]),
            false,
            all_tools,
            roots,
        ),
        expected_pnpm
    );
    let cmd_args = [PathBuf::from("/d"), PathBuf::from("/c"), win_cmd_shim];
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(Path::new(r"C:\Windows\System32\cmd.exe"), &cmd_args),
            false,
            all_tools,
            roots,
        ),
        expected_pnpm
    );
    let ps1_args = [PathBuf::from("-File"), win_ps1_shim];
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(Path::new("powershell.exe"), &ps1_args),
            false,
            all_tools,
            roots,
        ),
        expected_pnpm
    );
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Pi,
            CommandInvocation::new(&single_quoted_pi_shim, &[]),
            true,
            all_tools,
            roots,
        ),
        vec![step(
            "/usr/bin/pnpm",
            &["add", "-g", "@earendil-works/pi-coding-agent@latest"]
        )]
    );
    assert!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(&local_shim, &[]),
            false,
            all_tools,
            roots,
        )
        .is_empty()
    );

    // Bun decoupled `globalDir` via `bun pm ls -g` + non-symlinked `~/.bun/bin/omp` binary.
    let parsed = parse_bun_global_root_from_pm_ls(&format!(
        "bun notice\n{} node_modules (1 installed)\n└── @oh-my-pi/pi-coding-agent@18.15.0\n",
        tmp.join("bun-custom-global").display()
    ))
    .unwrap();
    assert_eq!(parsed, bun_global_nm);
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Omp,
            CommandInvocation::new(Path::new("/Users/dev/.bun/bin/omp"), &[]),
            true,
            all_tools,
            roots,
        ),
        vec![step(
            "/usr/bin/bun",
            &["install", "-g", "@oh-my-pi/pi-coding-agent@latest"]
        )]
    );

    // Windows Bun `<tool>.exe` + `<tool>.bunx` sidecar outside `~/.bun/bin` (e.g. Scoop Bun).
    let scoop_codex_exe = scoop_bun_bin.join("codex.exe");
    std::fs::write(&scoop_codex_exe, b"MZ").unwrap();
    std::fs::write(scoop_bun_bin.join("codex.bunx"), b"@openai/codex").unwrap();
    assert_eq!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Codex,
            CommandInvocation::new(&scoop_codex_exe, &[]),
            false,
            all_tools,
            roots,
        ),
        vec![step(
            "/usr/bin/bun",
            &["install", "-g", "@openai/codex@latest"]
        )]
    );
    assert!(
        resolve_fallback_chain_for_platform(
            AutoUpdateTarget::Claude,
            CommandInvocation::new(
                Path::new(
                    "/home/user/.bun/install/global/node_modules/@anthropic-ai/claude-code/cli.js"
                ),
                &[],
            ),
            false,
            all_tools,
            roots,
        )
        .is_empty()
    );
    assert_eq!(parse_bun_global_root_from_pm_ls(""), None);
    assert_eq!(
        parse_bun_global_root_from_pm_ls("error: No package.json was found"),
        None
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
