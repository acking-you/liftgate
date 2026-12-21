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
Antigravity is official-CLI-only. There are two narrow exceptions. Do not extend
them to other providers or expand their scope:

- **Grok Bot:** the existing integration.
- **Gemini App:** the visible chat of `gemini.google.com`, which means the `/app`
  page and `StreamGenerate`, with a session cookie the user pastes. The cookie goes
  to that origin only. Emulate client tools in the conversation, call no other
  internal service, and report sign-in and usage refusals instead of working
  around them or switching to the Gemini API.

Never bypass authentication, inspect private credential stores or reverse-engineer
closed binaries outside those exceptions. Never expose secrets in arguments, logs,
responses or commits.

## References

[Architecture](docs/architecture.md) · [Providers](docs/providers.md) ·
[API](docs/api.md) · [Usage](docs/usage.md) · [CI checks](.github/workflows/syntax-check.yml)
