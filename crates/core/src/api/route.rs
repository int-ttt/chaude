//! Routing on State: user text to the main child, haiku prompter, tui and coder workers; switch and resident handling.

use super::*;
use crate::error::Error;

impl State {
    pub(super) fn submit(&mut self, text: String) {
        // Go handle (repl.go:1080): pollDrains runs first, so finished drains queue their notices for this turn.
        self.reap_drains();
        // Go handle (repl.go:1081): the next user line hides the restored agents.
        if !self.restored_rows.is_empty() {
            self.restored_rows.clear();
            self.emit(UiEvent::AgentsRestored { rows: Vec::new() });
        }
        if self.proc.is_none() {
            self.emit(UiEvent::Error("claude is not running".to_string()));
            return;
        }
        // Go /clear and /rotate are session commands, not turns: they run here and never reach the child as text.
        let cmd = text.trim();
        if cmd == "/clear" || cmd == "/rotate" {
            if self.busy() || self.prompter.waiting() {
                self.emit(UiEvent::Error(format!("{cmd} needs an idle session")));
                return;
            }
            if cmd == "/clear" {
                self.clear_session();
            } else {
                self.manual_rotate();
            }
            return;
        }
        // Go /model NAME (tui.go runTUI): a session command too, handled as a rotation to the new model.
        if let Some(model) = cmd.strip_prefix("/model ").map(str::trim)
            && !model.is_empty()
        {
            if self.busy() || self.prompter.waiting() {
                self.emit(UiEvent::Error("/model needs an idle session".to_string()));
                return;
            }
            self.model_switch(model.to_string());
            return;
        }
        // /lang CODE (TUI and plain /lang, after the setting is saved and the process language set): a handoff so the
        // fresh main child starts with the new --settings language. Busy: the saved language applies at the next rotation.
        if let Some(code) = cmd.strip_prefix("/lang ").map(str::trim)
            && !code.is_empty()
        {
            if self.busy() || self.prompter.waiting() {
                self.emit(UiEvent::Error(
                    "language saved; the running session switches on the next /rotate".to_string(),
                ));
                return;
            }
            self.set_busy(true);
            self.emit(UiEvent::Busy(true));
            if !self.start_handoff(format!("lang {code}")) {
                self.set_busy(false);
                self.emit(UiEvent::Busy(false));
            }
            return;
        }
        // /mcp and /chrome: chaude-handled, since they change the settings the main child is spawned with (MCP list,
        // --chrome). Both restart the child, so they run only on an idle session.
        let mut words = cmd.split_whitespace();
        if let Some(name @ ("/mcp" | "/chrome")) = words.next() {
            if self.busy() || self.prompter.waiting() {
                self.emit(UiEvent::Error(format!("{name} needs an idle session")));
                return;
            }
            let rest: Vec<&str> = words.collect();
            if name == "/mcp" {
                self.mcp_command(&rest);
            } else {
                self.chrome_command(rest.first().copied().unwrap_or(""));
            }
            return;
        }
        if self.busy() || self.prompter.waiting() {
            if self.interject(&text) {
                return;
            }
            self.queue.push_back(text);
            self.emit(UiEvent::Queued(self.queue.len()));
            self.emit_queue();
            return;
        }
        self.begin_turn(text);
    }

    // Mid-turn interjection: the text goes straight to the running child as a user frame, and the child injects it at
    // its next tool boundary. Only a plain running turn takes it; a held reply, a handoff, a permission or question
    // prompt, or a failed write falls back to the queue (false).
    fn interject(&mut self, text: &str) -> bool {
        if !self.busy() || self.prompter.waiting() || self.held.is_some() || self.handoff.is_some()
        {
            return false;
        }
        if self.tui_deadline.is_some() {
            return false;
        }
        let Some(p) = self.proc.as_mut() else {
            return false;
        };
        if p.write_user(text).is_err() {
            return false;
        }
        self.emit(UiEvent::Interjected(text.to_string()));
        true
    }

    // Sends text to the main child as a turn; the engine is busy only when it went out.
    pub(super) fn dispatch(&mut self, text: &str) {
        // Go routeOrch: mode f sends a workspace-tagged line to its haiku session and an untagged line to the main model.
        let routed = self.router.route(text, &self.cfg.model, Instant::now());
        match routed.target {
            orch::Target::Current => {}
            orch::Target::Main => {
                if let Some(m) = self.router.main_model().map(str::to_string)
                    && m != self.opts.model
                {
                    if self.start_switch_handoff(&m, &routed.text) {
                        return;
                    }
                    self.orch_child(m, None);
                }
            }
            orch::Target::Resume { session_id, .. } => {
                self.orch_child("haiku".to_string(), Some(session_id));
            }
            orch::Target::Fresh { .. } => self.orch_child("haiku".to_string(), None),
        }
        self.cur_task = routed.text.clone();
        if self.send_turn(&routed.text) {
            // send_turn starts no clock from idle, so dispatch starts it once the phase is busy.
            self.set_busy(true);
            self.start_turn_clock();
            self.emit(UiEvent::Busy(true));
        }
    }

    // Go switchChild: the active main child is parked, then the child for the new model is reused live,
    // resumed from its registry row, or started new with the handoff snapshot in front of its first prompt.
    // resume keeps a live workspace session, None starts a fresh one.
    pub(super) fn orch_child(&mut self, model: String, resume: Option<String>) {
        let switched = model != self.model;
        if switched {
            self.park_active();
        }
        self.model = model.clone();
        self.opts.model = model.clone();
        // The previous pick_child row belongs to the child that is now parked or replaced.
        if self.picked_row.take().is_some() {
            self.emit_agent_rows();
        }
        if let Some(sid) = resume {
            self.resume_session(&sid);
            return;
        }
        let cwd = self.client_cwd();
        let key = child_key(&cwd, &model, "");
        let parked = match self.pick_for(&model) {
            ChildAction::UseLive => self.children.take(&key),
            ChildAction::Resume => {
                if let Some(r) = self.child_row(&cwd, &model) {
                    self.resume_session(&r.session_id);
                    self.picked_row = Some(picked_agent_row(&r.session_id, &model, now_secs()));
                    self.emit_agent_rows();
                }
                return;
            }
            ChildAction::StartNew => None,
        };
        match parked {
            Some(p) => self.restore_child(p),
            // A pending snapshot (import or kept rotation) stays for the new child (Go switchChild).
            None => {
                self.restart_child();
            }
        }
    }

    // Registry row for (cwd, model), as pickChild reads it.
    pub(super) fn child_row(&self, cwd: &str, model: &str) -> Option<RegRow> {
        self.clients
            .as_ref()
            .and_then(|reg| reg.get(cwd, model))
            .map(|r| RegRow {
                parked: r.state == PARKED,
                session_id: r.session_id,
                owner_pid: r.owner_pid,
                last_api: stamp_time(r.last_api),
                last_ctx: u64::try_from(r.last_ctx).unwrap_or(0),
            })
    }

    // Go pickChild for the (cwd, model) child: reuse live, resume the registry row, or start new.
    pub(super) fn pick_for(&self, model: &str) -> ChildAction {
        let cwd = self.client_cwd();
        let live = self.children.warm_info(&child_key(&cwd, model, ""));
        let row = self.child_row(&cwd, model);
        // Go pickChild compares against thresholdFor(target): Opus gets its own 200k limit.
        let limit = threshold_for(model, self.cfg.rotate_threshold);
        pick_child::pick_child(
            live,
            row.as_ref(),
            limit,
            SystemTime::now(),
            pick_warm_window(&self.cfg),
        )
    }

    // Go switchChild snapshot: a switch to a fresh child first runs the handoff turn on the running child. The
    // prompt is held in switch_to and sent to the new child when the handoff ends (finish_handoff).
    pub(super) fn start_switch_handoff(&mut self, model: &str, text: &str) -> bool {
        let pick = self.pick_for(model);
        let due = switch_needs_handoff(
            &self.pending_snapshot,
            self.recent.len(),
            self.proc.is_some(),
            pick,
            self.handoff.is_some(),
        );
        if !due {
            return false;
        }
        self.switch_to = Some((model.to_string(), text.to_string()));
        self.set_busy(true);
        self.emit(UiEvent::Busy(true));
        if self.start_handoff(format!("route {model}")) {
            return true;
        }
        self.switch_to = None;
        self.set_busy(false);
        self.emit(UiEvent::Busy(false));
        false
    }

    // Go switchChild after the snapshot: the old child is parked under its own model, the new child for the
    // target starts with the snapshot in front of the held prompt.
    pub(super) fn complete_switch(&mut self, model: String, text: String, snapshot: String) {
        self.park_active();
        self.model = model.clone();
        self.opts.model = model;
        self.restart_child();
        self.pending_snapshot = snapshot;
        self.cur_task = text.clone();
        if !self.send_turn(&text) {
            self.set_busy(false);
            self.emit(UiEvent::Busy(false));
        }
    }

    // Go parkOld: the active main child stays alive under its (cwd, model) key and its registry row is parked.
    pub(super) fn park_active(&mut self) {
        let Some(proc) = self.proc.take() else {
            return;
        };
        let now = SystemTime::now();
        let last_api = self
            .last_api
            .and_then(|t| now.checked_sub(t.elapsed()))
            .unwrap_or(UNIX_EPOCH);
        let cwd = self.client_cwd();
        let key = child_key(&cwd, &self.model, "");
        let sid = self.sid.clone();
        let ctx = self.ctx_tokens;
        if let Some(reg) = &self.clients {
            reg.upsert(ClientRec {
                cwd: cwd.clone(),
                model: self.model.clone(),
                session_id: sid.clone(),
                state: PARKED.to_string(),
                last_api: now_stamp(),
                last_ctx: i64::try_from(ctx).unwrap_or(i64::MAX),
                owner_pid: std::process::id(),
                child_pid: proc.pid(),
                ..Default::default()
            });
        }
        let epoch = self.epoch;
        self.children.park(
            &key,
            Parked {
                sess: ParkedProc { proc, epoch, sid },
                model: self.model.clone(),
                last_api,
                last_ctx: ctx,
                busy: !self.agents.is_empty(),
            },
        );
    }

    // Go endAllParked("clear"): every parked child is ended and its registry row marked, so a /clear cannot bring
    // them back (their pre-clear session ids included).
    pub(super) fn end_all_parked(&mut self) {
        let cwd = self.client_cwd();
        for (_, mut p) in self.children.take_all() {
            p.sess.close();
            if let Some(reg) = &self.clients {
                reg.mark_ended(&cwd, &p.model, "clear", now_stamp());
            }
        }
    }

    // Go switchChild with actUseLive: the parked child becomes the active one again under its own epoch.
    pub(super) fn restore_child(&mut self, p: Parked<ParkedProc>) {
        let ParkedProc { proc, epoch, sid } = p.sess;
        let pid = proc.pid();
        self.proc = Some(proc);
        self.epoch = epoch;
        self.sid = sid.clone();
        self.ctx_tokens = p.last_ctx;
        self.last_api = SystemTime::now()
            .duration_since(p.last_api)
            .ok()
            .and_then(|age| Instant::now().checked_sub(age));
        self.open_tools.clear();
        self.interrupted_at = None;
        self.stray_results = 0;
        self.pending_perm.clear();
        self.opts.resume = None;
        self.upsert_live(pid, sid);
        // The restored child's id is now the main id (/status and /view read it from SessionIds).
        self.emit_session_ids();
        self.emit_status(self.cost_usd);
    }

    // Adds or removes an opus Agent and emits OpusBusy only when the running state changes.
    pub(super) fn opus_set(&mut self, id: &str, on: bool) {
        let before = !self.opus_agents.is_empty();
        if on {
            self.opus_agents.insert(id.to_string());
        } else {
            self.opus_agents.remove(id);
        }
        let after = !self.opus_agents.is_empty();
        if before != after {
            self.emit(UiEvent::OpusBusy(after));
        }
    }

    pub(super) fn resident_busy(&mut self, role: &str, busy: bool, prompt: &str) {
        let (prompt, started_at) = if busy {
            (
                prompt.lines().next().unwrap_or_default().to_string(),
                now_secs(),
            )
        } else {
            (String::new(), 0)
        };
        let model = if busy {
            self.resident_model(role)
        } else {
            String::new()
        };
        self.emit(UiEvent::ResidentBusy {
            role: role.to_string(),
            busy,
            model,
            prompt,
            started_at,
        });
    }

    // Sends text to the prompter. A spawn, start or write failure falls back to the raw prompt (Go).
    pub(super) fn start_prompter(&mut self, text: String) {
        if self.prompter_proc.is_none()
            && let Err(e) = self.spawn_prompter()
        {
            self.notice(prompter_notice(&tf(Msg::Error, &[&e])));
            self.dispatch(&text);
            return;
        }
        let phase = match self.prompter.start(&text) {
            Ok(phase) => phase,
            Err(e) => {
                self.notice(prompter_notice(&tf(Msg::Error, &[&e])));
                self.dispatch(&text);
                return;
            }
        };
        self.stage("prompter", phase);
        self.prompter_deadline = Some(Instant::now() + self.cfg.prompter_timeout);
        self.resident_busy("prompter", true, &text);
        let wrote = match self.prompter_proc.as_mut() {
            Some(p) => p.write_user(&text).map_err(Error::from),
            None => Err(Error::Msg("prompter not running".to_string())),
        };
        if let Err(e) = wrote {
            self.prompter_proc = None;
            if let Some(o) = self.prompter.fail(&format!("prompter write failed: {e}")) {
                self.finish_prompter(o);
            }
        }
    }

    // Go residentSlots prompter: haiku with the minimal shape and the prompter rule. Kept alive across prompts.
    pub(super) fn spawn_prompter(&mut self) -> Result<(), Error> {
        self.resident_sids.remove("prompter");
        let opts = SpawnOpts {
            model: self.resident_model("prompter"),
            resume: self.resume_pending.remove("prompter"),
            max_budget_usd: 0.0,
            shape: Shape {
                minimal: true,
                rule: PROMPTER_RULE.to_string(),
                ..Shape::default()
            },
            resident: true,
            ..self.opts.clone()
        };
        self.prompter_epoch += 1;
        let epoch = self.prompter_epoch;
        let p = proc::spawn(&opts, self.self_tx.clone(), move |m| {
            Input::Prompter(epoch, m)
        })?;
        self.prompter_proc = Some(p);
        Ok(())
    }

    // The prompter's result line is its reply.
    pub(super) fn on_prompter_line(&mut self, line: &str) {
        if let Ok(Event::ControlRequest(c)) = parse_line(line)
            && c.request.subtype == "can_use_tool"
        {
            deny_parked(self.prompter_proc.as_mut(), &c.request_id);
            return;
        }
        let Ok(Event::Result(r)) = parse_line(line) else {
            return;
        };
        self.note_resident("prompter", r.session_id.clone());
        self.role_context("prompter", r.usage.as_ref());
        if let Some(o) = self.prompter.reply(&r.result.unwrap_or_default()) {
            self.finish_prompter(o);
        }
    }

    pub(super) fn on_prompter_eof(&mut self) {
        self.prompter_proc = None;
        if let Some(o) = self.prompter.fail("exited") {
            self.finish_prompter(o);
        }
    }

    // Ends the prompter wait: its stage row, then the outcome goes to the main child as a turn.
    pub(super) fn finish_prompter(&mut self, o: PrompterOutcome) {
        if self.prompter_deadline.take().is_some() {
            self.resident_busy("prompter", false, "");
        }
        match o.stage {
            Some(StagePhase::Failed(text)) => self.notice(text),
            Some(phase) => self.stage("prompter", phase),
            None => {}
        }
        self.dispatch(&o.text);
    }

    // Go viaTUI: the main reply goes to the tui child. Failures keep the main reply (the stage row says why).
    pub(super) fn start_tui(&mut self, reply: String) {
        if self.tui_proc.is_none()
            && let Err(e) = self.spawn_tui()
        {
            self.finish_tui(Err(Error::Msg(tf(Msg::Error, &[&e]))));
            return;
        }
        self.stage("tui", StagePhase::Working);
        self.tui_deadline = Some(Instant::now() + self.cfg.tui_timeout);
        self.resident_busy("tui", true, &reply);
        let mut prompt = tui_prompt(&reply, crate::i18n::current());
        if let Some(note) = self.res_carry.remove("tui") {
            prompt = format!("{PREAMBLE}\n\n{note}\n\n{prompt}");
        }
        let wrote = match self.tui_proc.as_mut() {
            Some(p) => p.write_user(&prompt).map_err(Error::from),
            None => Err(Error::Msg("tui not running".to_string())),
        };
        if let Err(e) = wrote {
            self.tui_proc = None;
            self.finish_tui(Err(Error::Msg(tf(
                Msg::Error,
                &[&format!("write failed: {e}")],
            ))));
        }
    }

    // Go residentSlots tui: haiku with the minimal shape and the haiku-output agent body. Kept alive across turns.
    pub(super) fn spawn_tui(&mut self) -> Result<(), Error> {
        self.resident_sids.remove("tui");
        let cwd = self.opts.cwd.clone().unwrap_or_else(|| ".".into());
        let rule = self.agent_rule(&cwd, "haiku-output");
        let opts = SpawnOpts {
            model: self.resident_model("tui"),
            resume: self.resume_pending.remove("tui"),
            max_budget_usd: 0.0,
            shape: Shape {
                minimal: true,
                rule,
                ..Shape::default()
            },
            resident: true,
            ..self.opts.clone()
        };
        self.tui_epoch += 1;
        let epoch = self.tui_epoch;
        let p = proc::spawn(&opts, self.self_tx.clone(), move |m| Input::Tui(epoch, m))?;
        self.tui_proc = Some(p);
        Ok(())
    }

    // Go runResidentCoder: the first idle coder takes the task (spawned if not running). Busy coders are skipped.
    // waiter (MCP calls only) gets the reply or the failure reason.
    pub(super) fn start_coder(
        &mut self,
        task: String,
        waiter: Option<Sender<Result<String, String>>>,
    ) {
        let task = task.trim().to_string();
        if task.is_empty() {
            self.emit(UiEvent::Error("task is required".to_string()));
            answer(waiter, Err("task is required".to_string()));
            return;
        }
        let extra = self.cfg.extra_coders.min(MAX_EXTRA_CODERS);
        let idle = (0..=extra).find(|&i| self.coders.get(i).is_none_or(|c| c.deadline.is_none()));
        let Some(i) = idle else {
            self.stage(
                "coder",
                StagePhase::Failed("all resident coders are busy".into()),
            );
            answer(waiter, Err("all resident coders are busy".to_string()));
            return;
        };
        let role = coder_role(i);
        if self.coders.len() <= i {
            self.coders.resize_with(i + 1, Coder::default);
        }
        if self.coders[i].proc.is_none()
            && let Err(e) = self.spawn_coder(i)
        {
            self.stage(
                &role,
                StagePhase::Failed(format!("coder spawn failed: {e}")),
            );
            answer(waiter, Err(format!("coder spawn failed: {e}")));
            return;
        }
        self.stage(&role, StagePhase::Working);
        self.coders[i].deadline = Some(Instant::now() + self.cfg.coder_timeout);
        self.coders[i].progress.clear();
        self.coders[i].changed.clear();
        self.resident_busy(&role, true, &task);
        self.coders[i].idle_since = None;
        self.coders[i].waiter = waiter;
        let mut text = format!("{task}{CODER_REPLY_FORMAT}");
        if let Some(note) = self.res_carry.remove(&role) {
            text = format!("{PREAMBLE}\n\n{note}\n\n{text}");
        }
        self.coders[i].task = Some(text.clone());
        let wrote = match self.coders[i].proc.as_mut() {
            Some(p) => p.write_user(&text).map_err(Error::from),
            None => Err(Error::Msg("coder not running".to_string())),
        };
        if let Err(e) = wrote {
            self.drop_coder(i);
            self.finish_coder(i, Err(Error::Msg(format!("coder write failed: {e}"))));
        }
    }

    // Go spawnResident: after the main child starts, the prompter, tui and base coder start and stay parked,
    // in slot-table order (main is already up). A failed spawn is left to its first use, which reports it.
    pub(super) fn spawn_residents(&mut self) {
        if self.coders.is_empty() {
            self.coders.resize_with(1, Coder::default);
        }
        let roles: Vec<&'static str> = self.resident_slots.iter().map(|(r, _)| *r).collect();
        for role in roles {
            let _ = match role {
                "prompter" => self.spawn_prompter(),
                "tui" => self.spawn_tui(),
                "coder" => self.spawn_coder(0),
                _ => Ok(()),
            };
        }
    }

    // Go residentSlots model of a role. A role outside the table (coder2..) is haiku, as Go coderSlot.
    pub(super) fn resident_model(&self, role: &str) -> String {
        self.resident_slots
            .iter()
            .find(|(r, _)| *r == role)
            .map_or_else(|| "haiku".to_string(), |(_, m)| m.clone())
    }

    // Go residentSlots coder: haiku with the haiku-coder agent body, the coder tools, strict MCP and no slash commands.
    pub(super) fn spawn_coder(&mut self, i: usize) -> Result<(), Error> {
        self.resident_sids.remove(&coder_role(i));
        let cwd = self.engine_cwd();
        let rule = format!(
            "{CODER_CHILD_NOTE}\n\n{}",
            self.agent_rule(&cwd, "haiku-coder")
        );
        let opts = SpawnOpts {
            model: self.resident_model(&coder_role(i)),
            resume: self.resume_pending.remove(&coder_role(i)),
            cwd: Some(cwd.clone()),
            max_budget_usd: 0.0,
            shape: Shape {
                minimal: false,
                tools: CODER_TOOLS.to_string(),
                strict_mcp: true,
                no_slash: true,
                rule,
                mcp_config: None,
                chrome: false,
            },
            resident: true,
            ..self.opts.clone()
        };
        self.coder_epoch += 1;
        let epoch = self.coder_epoch;
        self.coders[i].epoch = epoch;
        let p = proc::spawn(&opts, self.self_tx.clone(), move |m| {
            Input::Coder(i, epoch, m)
        })?;
        self.coders[i].proc = Some(p);
        // The idle timers run from spawn: the base coder starts at boot, before any task.
        self.coders[i].idle_since = Some(Instant::now());
        self.emit_coder_contexts();
        Ok(())
    }

    // A message is current only while its slot still has the child that sent it.
    pub(super) fn coder_matches(&self, i: usize, epoch: u64) -> bool {
        self.coders.get(i).is_some_and(|c| c.epoch == epoch)
    }

    // Kills the slot's child and bumps its generation, so its late lines are dropped.
    pub(super) fn drop_coder(&mut self, i: usize) {
        if let Some(mut p) = self.coders[i].proc.take() {
            p.kill();
        }
        self.coder_epoch += 1;
        self.coders[i].epoch = self.coder_epoch;
        self.coders[i].idle_since = None;
        self.emit_coder_contexts();
    }

    // Keeps the session id a resident result line carries, for its role; owned too.
    pub(super) fn note_resident(&mut self, role: &str, session_id: Option<String>) {
        if let Some(id) = session_id.filter(|id| !id.is_empty()) {
            self.note_own(&id);
            if self.resident_sids.get(role) != Some(&id) {
                self.record_session(role, &id);
            }
            self.resident_sids.insert(role.to_string(), id);
            self.emit_session_ids();
        }
    }

    // Ends an idle resident child with ClaudeProc::finish. Its session id stays in resume_pending, so the next
    // task respawns it with --resume on the same session.
    pub(super) fn exit_idle_coder(&mut self, i: usize) {
        if let Some(p) = self.coders[i].proc.take() {
            // The stdin close and the wait run off the actor thread, so an Interrupt is not held up by a 5 s exit.
            thread::spawn(move || {
                let mut p = p;
                p.finish(CODER_EXIT_WAIT);
            });
        }
        let role = coder_role(i);
        if let Some(sid) = self.resident_sids.get(&role).cloned() {
            self.resume_pending.insert(role, sid);
        }
        self.coder_epoch += 1;
        self.coders[i].epoch = self.coder_epoch;
        self.coders[i].idle_since = None;
        self.emit_coder_contexts();
    }

    // The coder's result line is its reply. An empty reply is a failure, as for the tui.
    pub(super) fn on_coder_line(&mut self, i: usize, line: &str) {
        if let Ok(Event::ControlRequest(c)) = parse_line(line)
            && c.request.subtype == "can_use_tool"
        {
            self.coder_permission(i, c);
            return;
        }
        if self.coders[i].deadline.is_none() {
            return;
        }
        // S22: a coder's text and file edits are kept while the task runs, for a partial reply on timeout.
        if let Ok(Event::Assistant(env)) = parse_line(line) {
            self.coder_progress(i, env);
            return;
        }
        let Ok(Event::Result(r)) = parse_line(line) else {
            return;
        };
        self.note_resident(&coder_role(i), r.session_id.clone());
        self.role_context(&coder_role(i), r.usage.as_ref());
        let raw = r.result.unwrap_or_default();
        if r.is_error == Some(true) && retryable_api_error(&raw) {
            if !self.coder_retry(i) {
                self.finish_coder(i, Err(Error::Msg(raw)));
            }
            return;
        }
        // A handoff note is kept whole: summarize_reply would cut it to its status lines.
        let text = if self.res_handoff.contains_key(&coder_role(i)) {
            raw.trim().to_string()
        } else {
            summarize_reply(&raw)
        };
        if text.is_empty() {
            self.finish_coder(i, Err(Error::Msg("coder empty reply".to_string())));
        } else {
            self.finish_coder(i, Ok(text));
        }
    }

    // S22: keeps the text and the Write/Edit/NotebookEdit files of a coder task in flight. The text is cut to its tail.
    pub(super) fn coder_progress(&mut self, i: usize, env: crate::event::MessageEnvelope) {
        let Some(Content::Blocks(blocks)) = env.message.content else {
            return;
        };
        for b in blocks {
            match b {
                Block::Text { text } => {
                    let c = &mut self.coders[i];
                    c.progress.push_str(&text);
                    if c.progress.len() > CODER_PARTIAL_CHARS * 8 {
                        c.progress = tail(&c.progress, CODER_PARTIAL_CHARS);
                    }
                }
                Block::ToolUse { name, input, .. } => {
                    let fp = input
                        .as_ref()
                        .and_then(|v| v.get("file_path"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let c = &mut self.coders[i];
                    if matches!(name.as_str(), "Write" | "Edit" | "NotebookEdit")
                        && !fp.is_empty()
                        && !c.changed.iter().any(|f| f == fp)
                    {
                        c.changed.push(fp.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    // Go parkedIdleEvent: a resident coder's can_use_tool is approved only while it is busy (coder_may_use);
    // every other request is denied with the Go parked note.
    pub(super) fn coder_permission(&mut self, i: usize, c: crate::event::ControlRequest) {
        let tool = c.request.tool_name.unwrap_or_default();
        let input = c.request.input.unwrap_or(Value::Null);
        let busy = self.coders[i].deadline.is_some();
        let cwd = self.engine_cwd();
        let allow = coder_may_use(busy, Some(&cwd), &tool, &input);
        // Busy: the tool is outside the coder's scope. Idle: no task runs, so the coder is parked.
        let note = if busy {
            "denied: outside the coder's scope (file tools inside cwd; Bash only while busy)"
        } else {
            "denied: coder parked (no task running)"
        };
        let res = match self.coders[i].proc.as_mut() {
            Some(p) if allow => p.write_permission(&c.request_id, true, input, ""),
            Some(p) => p.write_permission(&c.request_id, false, Value::Null, note),
            None => Ok(()),
        };
        if let Err(e) = res {
            self.emit(UiEvent::Error(format!("permission reply failed: {e}")));
        }
    }

    pub(super) fn on_coder_eof(&mut self, i: usize) {
        self.coders[i].proc = None;
        // A child that died keeps its session, so the next task respawns it with --resume (as exit_idle_coder does).
        let role = coder_role(i);
        if let Some(sid) = self.resident_sids.get(&role).cloned() {
            self.resume_pending.insert(role, sid);
        }
        self.emit_coder_contexts();
        if self.coders[i].deadline.is_some() && !self.coder_retry(i) {
            self.finish_coder(i, Err(Error::Msg("coder exited".to_string())));
        }
    }

    // Ends a coder task: its stage row, then the reply (or the failure reason) goes to the UI.
    pub(super) fn finish_coder(&mut self, i: usize, out: Result<String, Error>) {
        self.coders[i].task = None;
        self.coders[i].retries = 0;
        self.coders[i].retry_started = None;
        self.coders[i].retry_at = None;
        if self.coders[i].deadline.take().is_some() {
            self.resident_busy(&coder_role(i), false, "");
        }
        self.coders[i].idle_since = Some(Instant::now());
        let waiter = self.coders[i].waiter.take();
        let role = coder_role(i);
        answer(waiter, out.as_ref().cloned().map_err(|e| e.to_string()));
        if self.res_handoff.contains_key(&role) {
            let changed = self.coders[i].changed.clone();
            self.resident_handoff_end(Some(i), out, &changed);
            return;
        }
        // Every turn end is a handback: a failed task still sends its reason as the reply, so main never sees silence.
        match out {
            Ok(text) => {
                self.stage(&role, StagePhase::Done);
                self.emit(UiEvent::CoderReply {
                    role: role.clone(),
                    text,
                });
                // Over the threshold after a reply: the next task waits for the handoff note (see resident_handoff_end).
                if self.resident_rotation_due(&role) {
                    // Twice over the threshold: no note is asked for, the coder rotates with a minimal note.
                    if self.resident_over_double(&role) {
                        self.handoff_failed(Some(i), "context over 2x threshold");
                    } else {
                        self.start_resident_handoff(Some(i), 1);
                    }
                }
            }
            Err(reason) => {
                self.emit(UiEvent::CoderReply {
                    role: role.clone(),
                    text: tf(Msg::Error, &[&reason]),
                });
                self.stage(&role, StagePhase::Failed(reason.to_string()));
            }
        }
        // A deprecated (not routed) coder is not kept alive idle: it ends with its task and respawns lazily on the next
        // call, with --resume (see exit_idle_coder and start_coder).
        if !self.cfg.coder_routed && !self.res_handoff.contains_key(&role) {
            self.exit_idle_coder(i);
        }
    }

    // Over twice the rotation threshold for a resident role: its handoff is skipped (see finish_coder).
    fn resident_over_double(&self, role: &str) -> bool {
        let ctx = self.role_ctx.get(role).copied().unwrap_or(0);
        let limit = threshold_for(&self.resident_model(role), self.cfg.rotate_threshold);
        limit > 0 && ctx >= limit.saturating_mul(2)
    }

    // Over the rotation threshold after a reply, for a resident role (haiku-coder, tui). Main is not checked here.
    pub(super) fn resident_rotation_due(&self, role: &str) -> bool {
        let ctx = self.role_ctx.get(role).copied().unwrap_or(0);
        rotation_due(ctx, &self.resident_model(role), self.cfg.rotate_threshold)
    }

    // Sends the handoff prompt to the resident child that just replied (slot None is the tui), as attempt `attempts`.
    // Returns false when the write failed: the handoff is dropped and the rotation is held.
    pub(super) fn start_resident_handoff(&mut self, slot: Option<usize>, attempts: u32) -> bool {
        let role = slot.map_or_else(|| "tui".to_string(), coder_role);
        self.res_handoff.insert(role.clone(), attempts);
        self.stage(&role, StagePhase::Working);
        let wrote = match slot {
            Some(i) => {
                self.coders[i].deadline = Some(Instant::now() + self.cfg.handoff_timeout);
                self.coders[i].task = Some(HANDOFF_PROMPT.to_string());
                self.resident_busy(&role, true, HANDOFF_PROMPT);
                match self.coders[i].proc.as_mut() {
                    Some(p) => p.write_user(HANDOFF_PROMPT).map_err(Error::from),
                    None => Err(Error::Msg("coder not running".to_string())),
                }
            }
            None => {
                self.tui_deadline = Some(Instant::now() + self.cfg.handoff_timeout);
                self.resident_busy("tui", true, HANDOFF_PROMPT);
                match self.tui_proc.as_mut() {
                    Some(p) => p.write_user(HANDOFF_PROMPT).map_err(Error::from),
                    None => Err(Error::Msg("tui not running".to_string())),
                }
            }
        };
        if wrote.is_ok() {
            return true;
        }
        self.handoff_failed(slot, "child dead");
        false
    }

    // Ends a resident handoff turn. A valid note is carried into the role's next session, and the child is dropped so
    // that session starts fresh. An invalid note is asked for once more while the child is alive; after that the
    // failure goes to handoff_failed (a coder keeps running, the tui is rotated anyway). Returns true when a retry was
    // sent (the turn is still in flight). Err is the turn failing: "timeout" from tui_timeout, otherwise the child died.
    pub(super) fn resident_handoff_end(
        &mut self,
        slot: Option<usize>,
        out: Result<String, Error>,
        changed: &[String],
    ) -> bool {
        let role = slot.map_or_else(|| "tui".to_string(), coder_role);
        let attempts = self.res_handoff.remove(&role).unwrap_or(1);
        let (note, reason) = match out {
            Ok(t) => {
                let note = t.trim().to_string();
                let reason = if note.is_empty() {
                    "too short".to_string()
                } else if self.cfg.no_handoff_validate {
                    String::new()
                } else {
                    validate_handoff(&note, changed).join("; ")
                };
                (note, reason)
            }
            Err(e) if e.to_string() == "timeout" => (String::new(), "timeout".to_string()),
            Err(_) => (String::new(), "child dead".to_string()),
        };
        if !reason.is_empty() {
            let alive = match slot {
                Some(i) => self.coders[i].proc.is_some(),
                None => self.tui_proc.is_some(),
            };
            if alive && attempts < 2 {
                return self.start_resident_handoff(slot, attempts + 1);
            }
            self.handoff_failed(slot, &reason);
            return false;
        }
        self.drop_resident(slot, &role);
        self.res_carry.insert(role.clone(), note);
        self.stage(&role, StagePhase::Done);
        false
    }

    // Ends the resident's rotation after a failed handoff: it is rotated anyway, so the hold cannot repeat on every reply.
    // Reached only after the second failed attempt, a dead child, or a skipped handoff (over 2x threshold), so the hold
    // is bounded for the tui and the coder alike. The next session gets a minimal note. One message names the reason,
    // and the reason is logged.
    pub(super) fn handoff_failed(&mut self, slot: Option<usize>, reason: &str) {
        let role = slot.map_or_else(|| "tui".to_string(), coder_role);
        self.res_handoff.remove(&role);
        self.resident_busy(&role, false, "");
        self.stage(&role, StagePhase::Done);
        self.log_transcript(
            "handoff_failed",
            serde_json::json!({"role": role, "reason": reason}),
        );
        if let Some(i) = slot {
            self.coders[i].deadline = None;
            self.coders[i].task = None;
        } else {
            self.tui_deadline = None;
        }
        self.drop_resident(slot, &role);
        self.res_carry.insert(
            role.clone(),
            format!("The previous {role} context was rotated after a failed handoff ({reason}). No handoff note was carried."),
        );
        self.emit(UiEvent::Error(format!(
            "{role} rotated without handoff: {reason}"
        )));
    }

    // Drops a resident child and its session state, so its next session starts fresh.
    fn drop_resident(&mut self, slot: Option<usize>, role: &str) {
        self.role_ctx.remove(role);
        self.resident_sids.remove(role);
        self.resume_pending.remove(role);
        match slot {
            Some(i) => self.drop_coder(i),
            None => {
                if let Some(mut p) = self.tui_proc.take() {
                    p.kill();
                }
                self.tui_epoch += 1;
            }
        }
    }

    // The tui's result line is its answer. An empty answer is a failure (Go empty reply).
    pub(super) fn on_tui_line(&mut self, line: &str) {
        if let Ok(Event::ControlRequest(c)) = parse_line(line)
            && c.request.subtype == "can_use_tool"
        {
            deny_parked(self.tui_proc.as_mut(), &c.request_id);
            return;
        }
        if self.tui_deadline.is_none() {
            return;
        }
        let Ok(Event::Result(r)) = parse_line(line) else {
            return;
        };
        self.note_resident("tui", r.session_id.clone());
        self.role_context("tui", r.usage.as_ref());
        let text = r.result.unwrap_or_default().trim().to_string();
        if text.is_empty() {
            self.finish_tui(Err(Error::Msg(t(Msg::EmptyResponse).to_string())));
        } else {
            self.finish_tui(Ok(text));
        }
    }

    pub(super) fn on_tui_eof(&mut self) {
        self.tui_proc = None;
        if self.tui_deadline.is_some() {
            self.finish_tui(Err(Error::Msg(tf(Msg::Error, &[&"exited"]))));
        }
    }

    // With residents the main text waits for the tui answer. Text written before a tool call is the work plan: it is
    // shown when that tool call arrives, so it stays above the tools and the final reply still comes from the tui.
    pub(super) fn release_routed_text(&mut self) {
        if self.cfg.residents && self.busy() && self.handoff.is_none() {
            let text = std::mem::take(&mut self.routed_text);
            if !text.is_empty() {
                self.emit(UiEvent::TextDelta {
                    role: Role::Main,
                    text,
                });
                self.emit(UiEvent::MessageDone { role: Role::Main });
            }
        }
    }

    // Ends the tui wait: the answer (or its failure row), then the turn is over.
    pub(super) fn finish_tui(&mut self, out: Result<String, Error>) {
        if self.tui_deadline.take().is_some() {
            self.resident_busy("tui", false, "");
        }
        // The handoff turn's end: the answer was already shown, so the turn ends here (after_turn) unless a retry runs.
        if self.res_handoff.contains_key("tui") {
            if !self.resident_handoff_end(None, out, &[]) {
                self.after_turn();
            }
            return;
        }
        let raw = std::mem::take(&mut self.routed_text);
        match out {
            Ok(text) => {
                self.stage("tui", StagePhase::Done);
                self.emit(UiEvent::TuiAnswer { text });
                // Over the threshold after an answer: the handoff turn runs first, and after_turn waits for its end.
                if self.resident_rotation_due("tui") && self.start_resident_handoff(None, 1) {
                    return;
                }
            }
            Err(detail) => {
                // Go viaTUI: on failure the raw main reply is shown, then the notice.
                if !raw.is_empty() {
                    self.emit(UiEvent::TextDelta {
                        role: Role::Main,
                        text: raw,
                    });
                    self.emit(UiEvent::MessageDone { role: Role::Main });
                }
                self.notice(tui_notice(&detail.to_string()));
            }
        }
        self.after_turn();
    }

    // Writes one user frame and starts the turn clock. Returns false if the write failed.
    pub(super) fn send_turn(&mut self, text: &str) -> bool {
        // A release continuation keeps the task list; any other prompt starts a fresh one.
        if !std::mem::take(&mut self.continuation) && !self.queued_tasks.is_empty() {
            self.queued_tasks.clear();
            self.persist_tasks();
        }
        // Go handle/runTurn: each prompt starts a fresh ledger, and is refused when its next call would exceed the cap.
        if let Some(b) = self.budget.as_mut() {
            b.reset();
        }
        self.budget_hit = false;
        let est = self.estimate_next();
        if self.budget.as_ref().is_some_and(|b| !b.allow(est)) {
            self.emit_budget_stop();
            return false;
        }
        let Some(p) = self.proc.as_mut() else {
            return false;
        };
        // Go runTurn: queued notices go in front of the prompt; the pending snapshot of a rotated session goes in
        // front of the first prompt sent to it.
        let body = with_notices(&std::mem::take(&mut self.notices), text);
        let frame = if self.pending_snapshot.is_empty() {
            body
        } else {
            format!(
                "{}\n\n## Current user message\n{}",
                self.pending_snapshot, body
            )
        };
        match p.write_user(&frame) {
            Ok(()) => {
                self.pending_snapshot.clear();
                self.turn_prompt = text.to_string();
                self.turn_reply.clear();
                self.routed_text.clear();
                self.mark = MarkerFilter::default();
                self.start_turn_clock();
                self.stage("main", StagePhase::Working);
                self.last_activity = Instant::now();
                self.turn_cost_base = self.cost_usd;
                self.delegations = 0;
                self.spend = TurnSpend::new();
                self.turn_msg_usage.clear();
                true
            }
            Err(e) => {
                self.emit(UiEvent::Error(format!("write to claude failed: {e}")));
                false
            }
        }
    }

    // Go /model NAME (repl.go runTUI): the parked child for NAME is ended, the session model changes, and a rotation
    // runs with reason "model NAME". The handoff runs on the current child; the fresh child starts on NAME.
    pub(super) fn model_switch(&mut self, model: String) {
        self.end_parked(&model);
        self.model = model.clone();
        self.opts.model = model.clone();
        self.set_busy(true);
        self.emit(UiEvent::Busy(true));
        if !self.start_handoff(format!("model {model}")) {
            self.set_busy(false);
            self.emit(UiEvent::Busy(false));
        }
    }

    // Go endParked(key, reason): the parked child under (cwd, model) is closed and its registry row marked ended.
    pub(super) fn end_parked(&mut self, model: &str) {
        let cwd = self.client_cwd();
        if let Some(mut p) = self.children.take(&child_key(&cwd, model, "")) {
            p.sess.close();
            if let Some(reg) = &self.clients {
                reg.mark_ended(&cwd, model, "model-switch", now_stamp());
            }
        }
    }
}
