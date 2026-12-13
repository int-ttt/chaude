# Ask-user relay

Goal: when the resident child calls AskUserQuestion or ExitPlanMode, chaude shows it to the user and returns the answer (can_use_tool allow with updatedInput.answers / plan approve-or-reject), in every permission mode.

Step 1 (core+TUI): events.rs bypasses mode::decide for these two tools; new UiEvent::AskUser / PlanApproval; Engine::answer_question / answer_plan; non-can_use_tool control_requests get an error reply; interrupt denies pending requests; TUI option picker + free text + plan y/n with feedback; plain() fallback. Idle with no UI -> deny with "proceed with best judgment".

Step 2 (GUI): crates/gui state.rs/front.rs + web/index.html/app.js: question card with option buttons (multi-select checkboxes), "Other" text field, Submit/Decline; plan card with Approve / Reject+feedback.

Step 3 (live check): run chaude, prompt the child to ask a question with options, confirm the answer arrives in the child's tool_result; same for ExitPlanMode in plan mode.

Open: elicitation (MCP) not handled; haiku-* subagents have no AskUserQuestion in their tools lists by design (questions come from main only).
