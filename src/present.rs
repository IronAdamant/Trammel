//! What an agent reads, adjusted to the session it is in.
//!
//! Behind Mem-Harness (`MEM_HARNESS=1`) the agent sees each tool as
//! `$MEM_HARNESS_TOOL_PREFIX` + name, so hints, next calls, summaries and
//! descriptions name tools that way. In every session, a sentence that
//! points at a tool switched off by `TRAMMEL_DISABLE` / `TRAMMEL_TOOLS` or the
//! AGENTS.md block is left out: a hint must never name a tool the agent
//! cannot call. Behind the harness, advice that only fits a standalone
//! server (setting the server's `TRAMMEL_MCP_SURFACE`) is left out too.

use crate::groups::Switches;
use crate::json::Value;

/// Reply fields that are advice, and so are adjusted. Data (test output,
/// goals, notes an agent wrote) is never touched.
const ADVICE: &[&str] = &[
    "hint",
    "next",
    "summary",
    "note",
    "timeout_note",
    "message",
    "description",
    "instructions",
];

/// Text only a standalone setup can act on.
const STANDALONE: &[&str] = &["TRAMMEL_MCP_SURFACE"];

#[derive(Clone, Debug, Default)]
pub struct View {
    prefix: String,
    harness: bool,
    hidden: Vec<&'static str>,
}

impl View {
    pub fn new(prefix: &str, harness: bool, switches: &Switches) -> View {
        let hidden = crate::tools::all_names()
            .into_iter()
            .filter(|t| switches.check_call(t).is_err())
            .collect();
        View {
            prefix: prefix.to_string(),
            harness,
            hidden,
        }
    }

    /// From `MEM_HARNESS` and `MEM_HARNESS_TOOL_PREFIX`.
    pub fn from_env(switches: &Switches) -> View {
        let harness = std::env::var("MEM_HARNESS")
            .map(|v| v == "1")
            .unwrap_or(false);
        let prefix = std::env::var("MEM_HARNESS_TOOL_PREFIX").unwrap_or_default();
        View::new(&prefix, harness, switches)
    }

    /// The tools left out of every hint in this session.
    pub fn hidden(&self) -> &[&'static str] {
        &self.hidden
    }

    /// How the agent sees tool `name`.
    pub fn name(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }

    /// One advice text: sentences naming a hidden tool left out, tool names
    /// as the agent sees them.
    pub fn text(&self, text: &str) -> String {
        let kept: Vec<&str> = units(text)
            .into_iter()
            .filter(|unit| {
                !self.hidden.iter().any(|tool| names(unit, tool))
                    && !(self.harness && STANDALONE.iter().any(|s| unit.contains(s)))
            })
            .collect();
        let joined = kept.concat();
        let joined = joined.trim_end_matches([';', ' ']).to_string();
        let mut out = if joined.ends_with(['.', '?', '!', ')', '"'])
            || !text.trim_end().ends_with('.')
            || joined.is_empty()
        {
            joined
        } else {
            format!("{joined}.")
        };
        if !self.prefix.is_empty() {
            for tool in crate::tools::all_names() {
                out = prefix_tool(&out, tool, &self.prefix);
            }
        }
        out
    }

    /// Adjust every advice field in a reply, at any depth.
    pub fn value(&self, value: &mut Value) {
        match value {
            Value::Object(fields) => {
                for (key, item) in fields.iter_mut() {
                    match item {
                        Value::String(text) if ADVICE.contains(&key.as_str()) => {
                            *text = self.text(text)
                        }
                        other => self.value(other),
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.value(item)
                }
            }
            _ => {}
        }
    }
}

/// Sentences and clauses: split after ". ", "; " and ": " keeping the
/// separator with the unit before it.
fn units(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if matches!(bytes[i], b'.' | b';') && bytes[i + 1] == b' ' {
            out.push(&text[start..i + 2]);
            start = i + 2;
            i += 2;
            continue;
        }
        i += 1;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn word_char(c: Option<char>) -> bool {
    c.map(|c| c.is_ascii_alphanumeric() || c == '_')
        .unwrap_or(false)
}

/// Byte offsets where `tool` appears as a tool name in `text`. A name with
/// an underscore counts wherever it stands as a word; a one-word name
/// (`status`, `resume`) only right after "call " or "calls ", since it is also
/// an ordinary word.
fn spots(text: &str, tool: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(tool) {
        let at = from + found;
        let before = text[..at].chars().next_back();
        let after = text[at + tool.len()..].chars().next();
        let lead = text[..at].to_ascii_lowercase();
        let named = if tool.contains('_') {
            true
        } else {
            lead.ends_with("call ") || lead.ends_with("calls ")
        };
        if !word_char(before) && !word_char(after) && named {
            out.push(at);
        }
        from = at + tool.len();
    }
    out
}

fn names(text: &str, tool: &str) -> bool {
    !spots(text, tool).is_empty()
}

fn prefix_tool(text: &str, tool: &str, prefix: &str) -> String {
    let spots = spots(text, tool);
    if spots.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + spots.len() * prefix.len());
    let mut last = 0;
    for at in spots {
        out.push_str(&text[last..at]);
        out.push_str(prefix);
        last = at;
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness() -> View {
        let switches = Switches::parse(
            None,
            Some("locks, add_constraint, get_constraints, deactivate_constraint"),
        )
        .unwrap();
        View::new("trammel_", true, &switches)
    }

    #[test]
    fn hidden_tools_drop_their_sentence_and_the_rest_are_prefixed() {
        let view = harness();
        assert_eq!(
            view.text("Call get_constraints first. Then start_plan."),
            "Then trammel_start_plan."
        );
        assert_eq!(
            view.text(
                "Finish or record steps first, or call available_steps for steps you can claim now"
            ),
            ""
        );
        assert_eq!(
            view.text("Work on step 3; claim_step it first; then verify_step with plan_id 1"),
            "Work on step 3; then trammel_verify_step with plan_id 1"
        );
        assert_eq!(
            view.text("Call resume with the plan_id. The step's status is kept."),
            "Call trammel_resume with the plan_id. The step's status is kept."
        );
        assert_eq!(
            view.text("TRAMMEL_MCP_SURFACE=all adds record_steps. Done."),
            "Done."
        );
        // Already prefixed names and longer names are left alone.
        assert_eq!(
            view.text("trammel_job_status and verify_plan"),
            "trammel_job_status and trammel_verify_plan"
        );
        // Without the harness nothing is prefixed and standalone advice stays.
        let alone = View::new("", false, &Switches::default());
        assert_eq!(
            alone.text("TRAMMEL_MCP_SURFACE=all adds claim_step."),
            "TRAMMEL_MCP_SURFACE=all adds claim_step."
        );
    }

    #[test]
    fn only_advice_fields_change() {
        let view = harness();
        let mut reply = crate::canon::obj(vec![
            ("hint", Value::string("call job_status")),
            ("output", Value::string("job_status get_constraints")),
            (
                "nested",
                crate::canon::obj(vec![(
                    "next",
                    Value::string("Call get_constraints. Use verify_step."),
                )]),
            ),
        ]);
        view.value(&mut reply);
        assert_eq!(
            crate::canon::stable(&reply),
            r#"{"hint":"call trammel_job_status","nested":{"next":"Use trammel_verify_step."},"output":"job_status get_constraints"}"#
        );
    }
}
