# Agent development guide

## Project purpose

This repository contains a lightweight, Rust-first control plane for coding agents.
The product organizes work around projects. A project owns a group of role-based bots,
tasks, worktrees, messages, and artifacts. Every installation runs the same `agentd`
service and can host local work or connect to another service through the remote
protocol described in `docs/design-v0.1.md`.

## Source of truth

- `docs/design-v0.1.md` defines the initial architecture and protocol contracts.
- A change that affects a wire message, persisted state, path layout, or task transition
  must update `docs/design-v0.1.md` in the same change.
- Keep implementation details out of the design document when they do not affect a
  contract. Put those details in code comments or a focused document.

## Implementation principles

- Keep the core runtime in Rust.
- Treat each host as an execution boundary. Files, processes, credentials, Git state,
  and agent sessions belong to the host that runs them.
- Treat the web client as a controller. It must not substitute its own filesystem,
  environment variables, credentials, or host identity for the selected host.
- Use one `agentd` binary for local hosting, remote hosting, and remote-client mode.
- Prefer small, explicit modules over a broad plugin framework.
- Keep provider-specific behavior behind an agent adapter. The orchestration layer
  consumes declared capabilities instead of matching on provider names.
- Persist commands and state transitions before performing external side effects.
- Make remote commands idempotent with a caller-supplied request ID.
- Use optimistic concurrency for mutable project, task, run, and host records.
- Make reconnect and replay normal paths. A disconnected client must not cause a second
  worker to start without an explicit retry decision.

## File and data rules

- Runtime state belongs under the host state directory. It must not be written into a
  project checkout unless the user explicitly exports it.
- Project configuration may live in `.agentd/project.toml`. It must contain portable,
  non-secret configuration only.
- Optional role prompts and memory may live in `.agentd/bots/` when the user chooses to
  version them. Credentials, pairing tokens, session journals, and process logs stay
  outside the checkout.
- Worktrees are created and removed through the worktree service. Do not use ad hoc
  recursive deletion for a managed worktree.
- Every file API must canonicalize the target, enforce the selected host and workspace
  root, and reject path traversal. Symlink behavior must be explicit and tested.
- Uploads and attachments are staged outside the project tree. Import into a project is
  an explicit operation with a recorded event.
- Remote clients operate on host-qualified paths and IDs. Never accept a path from one
  host and apply it to another host.
- Secrets must never enter task messages, event payloads, logs, artifacts, or protocol
  error strings.

## Protocol rules

- All public protocol messages have a version and a stable request or event ID.
- Additive fields are preferred. Removing or changing a field requires a protocol
  version decision and a compatibility note.
- Command acknowledgements mean that intent was persisted. They do not mean that an
  Agent, Git operation, or file transfer has finished.
- Long-running work reports progress through events. Clients rebuild their view from a
  snapshot followed by events and do not infer authoritative state from local timers.
- A reconnect request includes the last event sequence observed by the client. The host
  either replays from that sequence or returns a fresh snapshot.
- Pairing links are short-lived and single-use. Long-lived credentials are exchanged
  over the authenticated connection and can be revoked independently.

## Task and run rules

- A task has one workflow state and one delivery state.
- A worker can report a result and request review. Only the coordinator or an authorized
  user can mark a task completed or approve delivery.
- Dependencies are checked atomically before dispatch.
- A task normally has one active run. Parallel attempts require an explicit mode and
  distinct worktrees.
- A run always records its host, project, task, bot, worktree, and provider instance.
- Stopping a run is idempotent. A lost connection is not evidence that a run stopped.

## Agent adapters

The initial adapters are Codex, Claude Code, OpenCode, Agy, and a configurable custom
CLI. Start with PTY and process lifecycle support. Add structured provider protocols only
behind the adapter boundary. Do not add provider-specific branches to task orchestration.

## Quality gates

Before submitting a change, run the checks that exist for the changed area.

```text
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
```

Protocol, path, and task-state changes need focused tests. State-machine tests must cover
valid transitions, invalid transitions, dependency checks, duplicate request IDs, retry,
cancellation, and reconnect replay.

Keep the default build usable without network services. Integration tests that need SSH,
Tailscale, or an installed provider must be opt-in and clearly named.

## Scope discipline

The initial product does not include a cloud relay, mobile client, plugin marketplace,
browser automation, or external issue tracker integration. Do not add those systems as
foundations for the first implementation. Keep extension points small and explicit so
they can be added later without coupling the core to a hosted service.
