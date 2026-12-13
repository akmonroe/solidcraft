# craft-android

Shared Android host for Craft apps (SolidCraft today; FieldCraft later). IME insets, SAF
document rules, foreground-service / notification state, and assistant HTTPS (webpki roots).
No SolidCraft CAD or command catalog dependency.

Assistant **tools** stay with each app (its MCP / control command set). Context-window
compaction lives in each app's chat UI (SolidCraft: `solidcraft_ui_egui::agent_chat::compact`).

JNI, logcat, and the bionic pthread-key wrap stay in the product cdylib (`apps/solidcraft-android`):
this crate is Shared (`cargo xtask shared`) and stays free of `unsafe`.

## Public API

| Item | Purpose |
|---|---|
| `HostConfig` | Activity class name and HTTP `User-Agent` for a product |
| `insets::Insets` | System bars / cutout / keyboard → egui safe area |
| `keyboard::{Typed, Visibility}` | IME text and show/hide policy (host-testable) |
| `documents::{Purpose, Answers, Links, Outgoing, mime_for, safe_name, …}` | SAF pick answers and linked-design copies |
| `graphics::Record` | Vulkan / GLES start fallback record |
| `resume` | Background-kill reopen markers |
| `agent_http::{Request, Response, FileSecrets, request, request_stream}` | Assistant HTTPS + file-backed keys |
| `assistant` | FGS / approval state; product registers [`assistant::NotificationHost`] |
| `write_atomic` | Whole-file replace helper |

## SolidCraft entry

`apps/solidcraft-android` keeps `android_main`, `java` (JNI), `logcat`, `tls_keys`, pointers,
and the shell around `SolveApp`. At start it sets the User-Agent, registers a
`NotificationHost` that forwards to JNI, wires `assistant::set_away_hook` for background
capture skip, and uses `agent_http` through a thin `agent_net` adapter. Java Activity,
manifest, MIME filters, and agent seed stay in the app.

## Building alone

`cargo xtask shared` builds this crate in a scratch workspace after extraction. Host tests:

```sh
cargo test -p craft-android --lib
```
