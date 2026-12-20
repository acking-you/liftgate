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

Use official CLI integrations or public APIs with user-supplied keys.
Antigravity is official-CLI-only. Two narrow exceptions exist for providers that
offer no public API:

- **Grok Bot.** The existing integration is unchanged: it reaches
  `aiserver.v1.GrokBotService` the way the Grok Bot desktop app does, and its scope
  does not grow.
- **Gemini App.** The Gemini App provider reaches only the request surface behind
  normal user-visible chat on `gemini.google.com` (the `/app` bootstrap page and
  `StreamGenerate`), with the cookie the user supplies. It does not reach into
  deeper internal services, does not bypass sign-in or usage limits, and does not
  depend on Gemini App's internal tool APIs: client tools are emulated through the
  conversation, and liftgate owns tool execution and permissions. A sign-in or
  quota refusal is surfaced, never silently switched to the Gemini Developer API.

Never bypass authentication, inspect private credential stores or reverse-engineer
closed binaries outside those exceptions. Never expose secrets in arguments, logs,
responses or commits.

## References

[Architecture](docs/architecture.md) · [Providers](docs/providers.md) ·
[API](docs/api.md) · [Usage](docs/usage.md) · [CI checks](.github/workflows/syntax-check.yml)
