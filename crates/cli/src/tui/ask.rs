// The AskUserQuestion and ExitPlanMode prompts (UiEvent::AskUser, UiEvent::PlanApproval), answered from the keyboard.
// Questions are answered one at a time: digits pick (multi-select: digits toggle, Enter submits), 'o' types an
// "Other" answer, Esc declines. A plan takes y (approve), or n then a feedback line and Enter (reject).

use chaude_core::api::AskQuestion;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

// Plan rows shown on the card; the rest is cut with a count.
const PLAN_ROWS: usize = 20;

#[derive(Debug, PartialEq)]
pub enum Ask {
    Questions {
        id: String,
        qs: Vec<AskQuestion>,
        // Index of the question on the card.
        cur: usize,
        answers: Vec<(String, String)>,
        // Multi-select marks of the current question, by option index.
        picked: Vec<bool>,
        // Some while the "Other" answer is typed.
        other: Option<String>,
    },
    Plan {
        id: String,
        plan: String,
        // Some while the rejection feedback is typed (after n).
        feedback: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    // Nothing final: the key only changed the typed text or the marks.
    Keep,
    // The card moved to the next question: draw it.
    Next,
    Answers {
        id: String,
        answers: Vec<(String, String)>,
    },
    Plan {
        id: String,
        approve: bool,
        feedback: Option<String>,
    },
    // Esc declines; Ctrl+C declines and interrupts the turn.
    Decline {
        id: String,
        interrupt: bool,
    },
}

impl Ask {
    pub fn questions(id: String, qs: Vec<AskQuestion>) -> Self {
        let picked = qs
            .first()
            .map(|q| vec![false; q.options.len()])
            .unwrap_or_default();
        Ask::Questions {
            id,
            qs,
            cur: 0,
            answers: Vec::new(),
            picked,
            other: None,
        }
    }

    pub fn plan(id: String, plan: String) -> Self {
        Ask::Plan {
            id,
            plan,
            feedback: None,
        }
    }

    // The card rows for the current state; the transcript keeps the rows drawn when the state changed.
    pub fn lines(&self) -> Vec<String> {
        match self {
            Ask::Questions {
                qs, cur, picked, ..
            } => {
                let Some(q) = qs.get(*cur) else {
                    return vec!["? no questions  (Esc: decline)".to_string()];
                };
                let mut out = vec![
                    format!("? {}  ({}/{})", q.header, cur + 1, qs.len()),
                    format!("  {}", q.question),
                ];
                for (i, (label, desc)) in q.options.iter().enumerate() {
                    let mark = match (q.multi_select, picked.get(i)) {
                        (true, Some(true)) => "[x] ",
                        (true, _) => "[ ] ",
                        _ => "",
                    };
                    let tail = if desc.is_empty() {
                        String::new()
                    } else {
                        format!(" - {desc}")
                    };
                    out.push(format!("  {}. {mark}{label}{tail}", i + 1));
                }
                out.push(if q.multi_select {
                    "  digits toggle · Enter submit · o other · Esc decline".to_string()
                } else {
                    "  digits pick · o other · Esc decline".to_string()
                });
                out
            }
            Ask::Plan { plan, feedback, .. } => {
                let mut out = vec!["? Plan approval (ExitPlanMode)".to_string()];
                out.extend(plan.lines().take(PLAN_ROWS).map(|l| format!("  {l}")));
                let more = plan.lines().count().saturating_sub(PLAN_ROWS);
                if more > 0 {
                    out.push(format!("  … {more} more lines"));
                }
                out.push(match feedback {
                    None => "  y approve · n reject · Esc reject".to_string(),
                    Some(_) => "  type feedback · Enter reject · Esc reject without it".to_string(),
                });
                out
            }
        }
    }

    // The text on the input row while the card types ("Other" answer or rejection feedback).
    pub fn typed(&self) -> Option<String> {
        let text = match self {
            Ask::Questions { other, .. } => other.as_ref(),
            Ask::Plan { feedback, .. } => feedback.as_ref(),
        }?;
        Some(if text.is_empty() {
            "type the answer, Enter submit".to_string()
        } else {
            text.clone()
        })
    }

    pub fn key(&mut self, key: KeyEvent) -> Reply {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return self.decline(true);
        }
        match self {
            Ask::Questions { .. } => self.key_question(key.code),
            Ask::Plan { .. } => self.key_plan(key.code),
        }
    }

    fn key_question(&mut self, code: KeyCode) -> Reply {
        let Some((multi, labels, typing)) = self.current() else {
            return self.decline(false);
        };
        if typing {
            return match code {
                KeyCode::Enter => {
                    let text = self.other_text().trim().to_string();
                    if text.is_empty() {
                        Reply::Keep
                    } else {
                        self.advance(text)
                    }
                }
                KeyCode::Esc => {
                    self.set_other(None);
                    Reply::Keep
                }
                KeyCode::Backspace => {
                    if let Some(b) = self.other_mut() {
                        b.pop();
                    }
                    Reply::Keep
                }
                KeyCode::Char(c) => {
                    if let Some(b) = self.other_mut() {
                        b.push(c);
                    }
                    Reply::Keep
                }
                _ => Reply::Keep,
            };
        }
        match code {
            KeyCode::Char('o' | 'O') => {
                self.set_other(Some(String::new()));
                Reply::Keep
            }
            KeyCode::Char(c @ '1'..='9') => {
                let idx = c as usize - '1' as usize;
                match labels.get(idx) {
                    None => Reply::Keep,
                    Some(_) if multi => {
                        self.toggle(idx);
                        Reply::Keep
                    }
                    Some(label) => self.advance(label.clone()),
                }
            }
            KeyCode::Enter if multi => {
                let picked = self.picked_labels(&labels);
                if picked.is_empty() {
                    Reply::Keep
                } else {
                    self.advance(picked.join(", "))
                }
            }
            KeyCode::Esc => self.decline(false),
            _ => Reply::Keep,
        }
    }

    fn key_plan(&mut self, code: KeyCode) -> Reply {
        let Ask::Plan { id, feedback, .. } = self else {
            return Reply::Keep;
        };
        match feedback {
            None => match code {
                KeyCode::Char('y' | 'Y') => Reply::Plan {
                    id: id.clone(),
                    approve: true,
                    feedback: None,
                },
                KeyCode::Char('n' | 'N') => {
                    *feedback = Some(String::new());
                    Reply::Keep
                }
                KeyCode::Esc => Reply::Plan {
                    id: id.clone(),
                    approve: false,
                    feedback: None,
                },
                _ => Reply::Keep,
            },
            Some(buf) => match code {
                KeyCode::Enter => Reply::Plan {
                    id: id.clone(),
                    approve: false,
                    feedback: Some(buf.trim().to_string()).filter(|s| !s.is_empty()),
                },
                KeyCode::Esc => {
                    *feedback = None;
                    Reply::Keep
                }
                KeyCode::Backspace => {
                    buf.pop();
                    Reply::Keep
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                    Reply::Keep
                }
                _ => Reply::Keep,
            },
        }
    }

    // Multi-select flag, option labels and "typing Other" of the current question; None when none is left.
    fn current(&self) -> Option<(bool, Vec<String>, bool)> {
        match self {
            Ask::Questions { qs, cur, other, .. } => qs.get(*cur).map(|q| {
                (
                    q.multi_select,
                    q.options.iter().map(|o| o.0.clone()).collect(),
                    other.is_some(),
                )
            }),
            Ask::Plan { .. } => None,
        }
    }

    fn id(&self) -> String {
        match self {
            Ask::Questions { id, .. } | Ask::Plan { id, .. } => id.clone(),
        }
    }

    fn decline(&self, interrupt: bool) -> Reply {
        Reply::Decline {
            id: self.id(),
            interrupt,
        }
    }

    fn other_mut(&mut self) -> Option<&mut String> {
        match self {
            Ask::Questions { other, .. } => other.as_mut(),
            Ask::Plan { .. } => None,
        }
    }

    fn other_text(&self) -> String {
        match self {
            Ask::Questions { other, .. } => other.clone().unwrap_or_default(),
            Ask::Plan { .. } => String::new(),
        }
    }

    fn set_other(&mut self, v: Option<String>) {
        if let Ask::Questions { other, .. } = self {
            *other = v;
        }
    }

    fn toggle(&mut self, idx: usize) {
        if let Ask::Questions { picked, .. } = self
            && let Some(p) = picked.get_mut(idx)
        {
            *p = !*p;
        }
    }

    fn picked_labels(&self, labels: &[String]) -> Vec<String> {
        match self {
            Ask::Questions { picked, .. } => labels
                .iter()
                .zip(picked.iter())
                .filter(|(_, p)| **p)
                .map(|(l, _)| l.clone())
                .collect(),
            Ask::Plan { .. } => Vec::new(),
        }
    }

    // Records the answer to the current question and moves on; the last one answers the whole card.
    fn advance(&mut self, answer: String) -> Reply {
        let Ask::Questions {
            id,
            qs,
            cur,
            answers,
            picked,
            other,
        } = self
        else {
            return Reply::Keep;
        };
        answers.push((qs[*cur].question.clone(), answer));
        *cur += 1;
        *other = None;
        if *cur >= qs.len() {
            return Reply::Answers {
                id: id.clone(),
                answers: std::mem::take(answers),
            };
        }
        *picked = vec![false; qs[*cur].options.len()];
        Reply::Next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn q(text: &str, multi: bool) -> AskQuestion {
        AskQuestion {
            question: text.to_string(),
            header: "H".to_string(),
            options: vec![
                ("pg".to_string(), "Postgres".to_string()),
                ("sqlite".to_string(), String::new()),
            ],
            multi_select: multi,
        }
    }

    fn type_str(a: &mut Ask, s: &str) {
        for c in s.chars() {
            assert_eq!(a.key(key(KeyCode::Char(c))), Reply::Keep);
        }
    }

    #[test]
    fn digit_picks_single_select_and_last_answer_completes_card() {
        let mut a = Ask::questions("q1".into(), vec![q("Db?", false), q("Color?", false)]);
        assert_eq!(a.key(key(KeyCode::Char('2'))), Reply::Next);
        assert_eq!(
            a.key(key(KeyCode::Char('1'))),
            Reply::Answers {
                id: "q1".into(),
                answers: vec![
                    ("Db?".into(), "sqlite".into()),
                    ("Color?".into(), "pg".into())
                ],
            }
        );
    }

    #[test]
    fn multi_select_digits_toggle_and_enter_joins_marks() {
        let mut a = Ask::questions("q2".into(), vec![q("Db?", true)]);
        assert_eq!(a.key(key(KeyCode::Enter)), Reply::Keep, "nothing picked");
        a.key(key(KeyCode::Char('1')));
        a.key(key(KeyCode::Char('2')));
        a.key(key(KeyCode::Char('2')));
        a.key(key(KeyCode::Char('2')));
        assert_eq!(
            a.key(key(KeyCode::Enter)),
            Reply::Answers {
                id: "q2".into(),
                answers: vec![("Db?".into(), "pg, sqlite".into())],
            }
        );
    }

    #[test]
    fn other_types_a_free_answer_and_esc_leaves_it() {
        let mut a = Ask::questions("q3".into(), vec![q("Db?", false)]);
        a.key(key(KeyCode::Char('o')));
        assert_eq!(a.typed().as_deref(), Some("type the answer, Enter submit"));
        type_str(&mut a, "mysql");
        assert_eq!(a.typed().as_deref(), Some("mysql"));
        a.key(key(KeyCode::Backspace));
        type_str(&mut a, "l");
        assert_eq!(
            a.key(key(KeyCode::Enter)),
            Reply::Answers {
                id: "q3".into(),
                answers: vec![("Db?".into(), "mysql".into())],
            }
        );
        let mut b = Ask::questions("q4".into(), vec![q("Db?", false)]);
        b.key(key(KeyCode::Char('o')));
        assert_eq!(b.key(key(KeyCode::Esc)), Reply::Keep, "Esc leaves Other");
        assert!(b.typed().is_none());
    }

    #[test]
    fn esc_declines_and_ctrl_c_declines_with_interrupt() {
        let mut a = Ask::questions("q5".into(), vec![q("Db?", false)]);
        assert_eq!(
            a.key(key(KeyCode::Esc)),
            Reply::Decline {
                id: "q5".into(),
                interrupt: false
            }
        );
        let mut b = Ask::questions("q6".into(), vec![q("Db?", false)]);
        assert_eq!(
            b.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Reply::Decline {
                id: "q6".into(),
                interrupt: true
            }
        );
    }

    #[test]
    fn plan_y_approves_and_n_rejects_with_feedback() {
        let mut a = Ask::plan("p1".into(), "1. read\n2. edit".into());
        assert_eq!(
            a.key(key(KeyCode::Char('y'))),
            Reply::Plan {
                id: "p1".into(),
                approve: true,
                feedback: None
            }
        );
        let mut b = Ask::plan("p2".into(), "plan".into());
        assert_eq!(a.lines().len(), 4);
        assert_eq!(b.key(key(KeyCode::Char('n'))), Reply::Keep);
        type_str(&mut b, "too big");
        assert_eq!(
            b.key(key(KeyCode::Enter)),
            Reply::Plan {
                id: "p2".into(),
                approve: false,
                feedback: Some("too big".into())
            }
        );
    }
}
