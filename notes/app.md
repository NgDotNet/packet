# app (GUI) — done
- Shell, theme (11 palettes + system), widgets, state, all HTTP-workflow views, dialogs, settings, demo/screenshot mode: done; `cargo test -p packet` 15 pass, no warnings.
- Screenshot: `packet --screenshot out.png --demo <view> --theme <id> --size WxH` (temp dir only).
- Placeholders for later agents: views/{runner,performance,mocks,monitors,capture,apispecs,git,vault,ai,stream}.rs (each: `State` + `ui(ui, app)`; stream also `State::closed(tab)`).
- Hooks: app.bg.spawn/blocking/apply/save_as/pick_file; app.target (collection/folder opened for a page); app.upsert_request/upsert_collection/set_variable; app.log/toasts/confirm.
- While a request tab is drawn its content is moved out of app.tabs: use RequestTab methods (e.g. cancel_now), not id lookups.
## Wave 2 (app) — done
- Editor folding/comment/auto-close/indent (widgets/{code,editing,folding}.rs), always-new-tab, macOS menu (menu.rs), console window, strict_http/max_header_bytes, script snippets, notes (comments.json), version compare, response validation.
- `app.vault_path()` = Store::app_dir()/vault.json (temp dir in demo). `widgets::combo()` gives chevron combo boxes.
- PACKET_HOME launch verified. Multiple requester windows not done. Native menu clicks not exercised.
