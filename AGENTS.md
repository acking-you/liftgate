# Working on Liftgate

Liftgate is a local gateway that lets people use their existing model subscriptions
and API keys with the coding agents they prefer. The user chooses the provider;
the agent keeps its familiar workflow, tools and workspace.

## Engineering rules

**Read and follow the [Rust guide](docs/2026-11-09-RUST.md) before changing Rust.**

- **Crates first.** Put new or growing subsystems in focused workspace crates.
  Use a module only for trivial or inseparable logic. Keep dependencies one-way.
- **Prefer zero-cost abstractions.** Use trait bounds for static dispatch and
  iterators to process data without unnecessary intermediate collections.
  Introduce runtime indirection or allocation only when the problem requires it.
- **Test only core contracts.** For Rust and web changes, follow the
  [six permitted test categories](docs/2026-11-09-RUST.md#tests-and-lints).
  Extend existing coverage first. Not every bug fix needs a new test.

## Provider access and privacy

For model providers, use official CLI integrations or public APIs with
user-supplied keys.
For Claude Code, the unmodified CLI may reuse a sign-in the user selected
and the same user-approved working directory across sessions of one instance.
Liftgate may use the CLI's auth status, hooks, status line and read-only
metadata from its own sessions for usage and resume. Keep temporary files and
callbacks private to each session. Leave credentials, sign-in, folder trust
and Code Mode consent to the user and the CLI.

Antigravity is official-CLI-only. There are two narrow exceptions. Do not extend
them to other providers or expand their scope:

- **Grok Bot:** the existing integration.
- **Gemini App:** the visible chat of `gemini.google.com`, on Google's own page in the
  browser the user already uses and is signed in to. Liftgate's browser extension opens
  the page, writes the message, reads the answer and deletes the chat it made, once the
  user has allowed that. The page makes every request. Never take the session out of the
  browser, call Google's services beside the page, hide the automation or answer a
  check that a person should. All messages share one modest pace. Report sign-in and
  usage refusals instead of working around them or switching to the Gemini API.

Provider integrations must respect authentication and consent. Do not
reverse-engineer closed provider binaries outside the exceptions above.

## Secrets

Keep secrets out of command arguments, logs, responses and commits.

## References

[Architecture](docs/architecture.md) · [Providers](docs/providers.md) ·
[Claude Code provider plan](docs/claude-code-provider-plan.zh-CN.md) ·
[API](docs/api.md) · [Usage](docs/usage.md) · [CI checks](.github/workflows/syntax-check.yml)
