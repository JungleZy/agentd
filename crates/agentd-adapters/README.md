# Adapter launch profiles

`AgentLaunchProfile` is the declarative capability table for the five built-in
providers. `launch_profile_for` and `launch_profiles` expose the same immutable
metadata to callers that need to render or validate a launch. The profile
describes prompt delivery, PTY and readiness timeout policy, model injection,
MCP injection, and version probing. Dynamic prompt text, model values, MCP
commands, environment values, credentials, and paths stay outside the profile.

The existing `build_launch_plan` API remains compatible and returns a plan with
readiness diagnostics. A process-launch boundary can use
`build_launch_plan_with_profile` or `build_launch_plan_strict` to validate the
profile before command construction. Those entry points reject unsupported
prompt/PTY combinations and unsafe readiness timeout choices without exposing
prompt or secret data in their diagnostics.

`PromptDelivery::default()` selects provider-native prompt arguments. A PTY
stdin prompt is reserved for profiles that declare `requires_stdin`. Portable
MCP attachment uses `McpMountDescriptor`, whose fields are limited to the MCP
name, project/run/bot IDs, and granted scopes. `build_launch_plan_with_mcp_descriptors`
turns those fields into the fixed `agentd mcp` stdio launcher without accepting
host paths or credentials.

## Bounded readiness handshake

`ReadyHandshakeProfile` and `LaunchHandshake` form the provider-neutral launch
boundary. Native prompt profiles can use the same state machine as the custom
PTY profile, while only a PTY stdin launch waits for a bounded ready signal.
Callers can feed a marker digest or first-output digest, select an explicit
deadline fallback, or cancel before the prompt is sent. `LaunchHandshakeResult`
reports `ready`, `fallback`, `timeout`, `invalid_transition`, `cancelled`, and
`failed` without exposing provider output.

`AgentLaunchPlan::safe_json`, `LaunchReadiness::safe_json`, and
`LaunchHandshake::safe_json` contain adapter kind, command/profile digests,
stable timeout or warning codes, and no dynamic prompt, model, MCP command,
credential, or host path. `McpMountDescriptor::safe_json` also carries the
portable project, run, bot, and granted scope IDs that are explicitly safe at
the adapter boundary.

The older `LaunchHandshake::new`, `transition`, `fallback_after_deadline`, and
`AgentAdapter::build_launch_plan` methods remain available. New callers can use
`ready_handshake_for`, `AgentLaunchPlan::ready_handshake`, or the trait's
`AgentAdapter::ready_handshake` method without matching on provider names.
