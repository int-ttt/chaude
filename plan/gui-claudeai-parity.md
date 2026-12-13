# GUI: claude.ai feature parity (crates/gui, tao+wry webview)

Goal: chaude-gui usable as a daily app with most claude.ai chat features. Core API stays Engine/EngineHandle; no new framework.

## [haiku] steps
1. Wire pickers (crates/gui/src/front.rs, commands.rs): rewind, /view, settings, model picker no longer hit commands::not_yet; use existing state.rs rewind/open_view/open_settings. Tests in state.rs/front.rs.
2. Frontend polish (crates/gui/web/app.js, index.html, style.css): slash-command menu on "/" (list from commands.rs), per-message copy button, light/dark/system theme toggle saved in localStorage, shortcuts Cmd/Ctrl+N new chat, Cmd/Ctrl+K focus input, Cmd/Ctrl+/ shortcut help.
3. Attachments: image paste + drag-drop + file picker -> Command::Submit gets attachments -> core proc.rs write_user sends stream-json content blocks (image base64, text file inline). Needs core change (crates/core/src/gui_bridge.rs, proc.rs, api.rs submit) + app.js.
4. Message actions: edit-and-resend and regenerate on last user turn via rewind; hover toolbar.
5. Chat list: search box, rename, delete (archive) in start screen/sidebar; title from first prompt.
6. Gate: cargo fmt/clippy -D warnings/test, GUI smoke (CHAUDE_GUI_SMOKE_START=chat, CHAUDE_GUI_SMOKE_SUBMIT), haiku-checker.

Out of scope: claude.ai cloud features (Projects sync, web search toggle, artifacts sandbox, voice). Files written by the agent show via /view instead of artifacts.
