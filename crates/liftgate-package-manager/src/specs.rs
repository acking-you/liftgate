//! Declarative Homebrew and Node package metadata for each coding harness.

use liftgate_types::config::AutoUpdateTarget;

/// How a package is addressed when upgrading through Homebrew (`brew upgrade`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrewPackageKind {
    /// Installed in `<prefix>/Cellar/<name>`: upgraded via `brew upgrade --formula <name>`.
    Formula,
    /// Installed in `<prefix>/Caskroom/<token>`: upgraded via `brew upgrade --cask <token>`.
    Cask,
    /// Kind not proven from disk layout: upgraded via `brew upgrade <name>`.
    Auto,
}

/// How a Node package directory is matched inside `node_modules/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodePackageMatcher {
    /// Exact `node_modules/<pkg>` directory match (for example `"@openai/codex"`).
    Exact(&'static str),
    /// Platform companion package prefix `node_modules/<prefix><target>` (for example
    /// `"@openai/codex-"` matching `@openai/codex-darwin-arm64`), mapped back to upgrading
    /// the top-level meta-package.
    CompanionPrefix(&'static str),
}

/// Mapping from an installed `node_modules` directory pattern to the top-level package
/// upgraded via `<manager> install/add -g <upgrade_pkg>@latest`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NodePackageRule {
    pub matcher: NodePackageMatcher,
    pub upgrade_pkg: &'static str,
}

impl NodePackageRule {
    #[must_use]
    pub const fn exact(pkg: &'static str) -> Self {
        Self {
            matcher: NodePackageMatcher::Exact(pkg),
            upgrade_pkg: pkg,
        }
    }

    #[must_use]
    pub const fn companion(prefix: &'static str, upgrade_pkg: &'static str) -> Self {
        Self {
            matcher: NodePackageMatcher::CompanionPrefix(prefix),
            upgrade_pkg,
        }
    }
}

/// Known Homebrew and Node package names for a coding harness target.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HarnessPackageSpec {
    /// Ordered candidate `(name, kind)` pairs checked against `<brew_prefix>/{Caskroom,Cellar}/<name>`.
    /// The last entry serves as the default package name when a prefix has no local receipt store.
    pub brew_packages: &'static [(&'static str, BrewPackageKind)],
    pub node_rules: &'static [NodePackageRule],
    /// Top-level package directories checked in `<bun_global_root>/<pkg>` for non-symlinked Bun binaries.
    pub bun_global_packages: &'static [&'static str],
}

const CLAUDE_NODE_RULES: &[NodePackageRule] =
    &[NodePackageRule::exact("@anthropic-ai/claude-code")];

const CODEX_NODE_RULES: &[NodePackageRule] = &[
    NodePackageRule::exact("@openai/codex"),
    NodePackageRule::companion("@openai/codex-", "@openai/codex"),
];

const OPENCODE_NODE_RULES: &[NodePackageRule] = &[
    NodePackageRule::exact("@opencode/cli"),
    NodePackageRule::exact("@opencode/cli-node"),
    NodePackageRule::exact("@opencode-ai/cli"),
    NodePackageRule::exact("@opencode-ai/cli-node"),
    NodePackageRule::exact("opencode-ai"),
    NodePackageRule::companion("@opencode/cli-node-", "@opencode/cli-node"),
    NodePackageRule::companion("@opencode/cli-", "@opencode/cli"),
    NodePackageRule::companion("@opencode-ai/cli-node-", "@opencode-ai/cli-node"),
    NodePackageRule::companion("@opencode-ai/cli-", "@opencode-ai/cli"),
    NodePackageRule::companion("opencode-darwin-", "opencode-ai"),
    NodePackageRule::companion("opencode-linux-", "opencode-ai"),
    NodePackageRule::companion("opencode-windows-", "opencode-ai"),
];

const OMP_NODE_RULES: &[NodePackageRule] = &[NodePackageRule::exact("@oh-my-pi/pi-coding-agent")];

const PI_NODE_RULES: &[NodePackageRule] = &[
    NodePackageRule::exact("@earendil-works/pi-coding-agent"),
    NodePackageRule::exact("@mariozechner/pi-coding-agent"),
];

const DSH_NODE_RULES: &[NodePackageRule] = &[NodePackageRule::exact("@deepseek-ai/dsh")];

#[must_use]
pub(crate) const fn harness_package_spec(target: AutoUpdateTarget) -> Option<HarnessPackageSpec> {
    match target {
        AutoUpdateTarget::Claude => Some(HarnessPackageSpec {
            brew_packages: &[("claude-code", BrewPackageKind::Cask)],
            node_rules: CLAUDE_NODE_RULES,
            bun_global_packages: &["@anthropic-ai/claude-code"],
        }),
        AutoUpdateTarget::Codex => Some(HarnessPackageSpec {
            brew_packages: &[("codex", BrewPackageKind::Cask)],
            node_rules: CODEX_NODE_RULES,
            bun_global_packages: &["@openai/codex"],
        }),
        AutoUpdateTarget::Opencode => Some(HarnessPackageSpec {
            brew_packages: &[
                ("opencode-v2", BrewPackageKind::Formula),
                ("opencode-beta", BrewPackageKind::Formula),
                ("opencode", BrewPackageKind::Formula),
            ],
            node_rules: OPENCODE_NODE_RULES,
            bun_global_packages: &[
                "@opencode/cli",
                "@opencode/cli-node",
                "@opencode-ai/cli",
                "@opencode-ai/cli-node",
                "opencode-ai",
            ],
        }),
        AutoUpdateTarget::Omp => Some(HarnessPackageSpec {
            brew_packages: &[("oh-my-pi", BrewPackageKind::Auto)],
            node_rules: OMP_NODE_RULES,
            bun_global_packages: &["@oh-my-pi/pi-coding-agent"],
        }),
        AutoUpdateTarget::Pi => Some(HarnessPackageSpec {
            // Keep strictly `pi-coding-agent` (never bare `pi`, which is an unrelated math formula in Homebrew Core).
            brew_packages: &[("pi-coding-agent", BrewPackageKind::Auto)],
            node_rules: PI_NODE_RULES,
            bun_global_packages: &[
                "@earendil-works/pi-coding-agent",
                "@mariozechner/pi-coding-agent",
            ],
        }),
        AutoUpdateTarget::Dsh => Some(HarnessPackageSpec {
            // Direct symlinked tap formulae (`Cellar/<name>/...`) still resolve via `detect_direct_homebrew_keg`;
            // omit bare `"dsh"` prefix guessing so it never collides with Homebrew Core's Distributed Shell `dsh`.
            brew_packages: &[],
            node_rules: DSH_NODE_RULES,
            bun_global_packages: &["@deepseek-ai/dsh"],
        }),
        AutoUpdateTarget::Liftgate | AutoUpdateTarget::Agy => None,
    }
}
