//! What a person lets run in a cloud environment without confirming it first (chosen per
//! project, for their own chats; see `project_prefs`).

use serde_json::Value;

/// Most commands a person can list.
pub const MAX_RULES: usize = 100;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Auto {
    /// writing and editing files
    pub files: bool,
    /// `none`, `listed` (those every part of which begins like one of `allow`), `all`
    pub commands: String,
    pub allow: Vec<String>,
}

impl Auto {
    /// Whether this call runs without asking.
    pub fn allows(&self, tool: &str, input: &Value) -> bool {
        match tool {
            "write_file" | "edit_file" => self.files,
            "run_command" => match self.commands.as_str() {
                "all" => true,
                "listed" => listed(input["command"].as_str().unwrap_or_default(), &self.allow),
                _ => false,
            },
            _ => false,
        }
    }
}

/// Tidies the commands a person listed: one per entry, spaces collapsed, no duplicates.
pub fn clean_rules(rules: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in rules {
        let r = words(r);
        if !r.is_empty() && r.chars().count() <= 200 && !out.contains(&r) && out.len() < MAX_RULES {
            out.push(r);
        }
    }
    out
}

fn words(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a command line is covered by the listed commands: every command in it (the parts
/// between `&&`, `||`, `;`, `|`, `&` and line ends) begins with one of them, as whole words.
/// Lines that can run something they don't show (`$(…)`, backticks, process substitution) or
/// that write their output to a file aren't covered, whatever they begin with. Quotes aren't
/// understood: a separator inside them splits too, which only ever makes a line ask.
fn listed(command: &str, allow: &[String]) -> bool {
    if command.contains("$(") || command.contains('`') || command.contains("<(") || command.contains(">(") {
        return false;
    }
    // output thrown away or joined isn't a file change
    let mut c = command.to_string();
    for harmless in ["2>&1", "&>/dev/null", "&> /dev/null", "2>/dev/null", "2> /dev/null", ">/dev/null", "> /dev/null"] {
        c = c.replace(harmless, " ");
    }
    if c.contains('>') {
        return false;
    }
    let mut any = false;
    for part in c.split(['\n', ';', '|', '&']) {
        let part = words(part);
        if part.is_empty() {
            continue;
        }
        any = true;
        if !allow.iter().any(|a| part == *a || part.strip_prefix(a.as_str()).is_some_and(|rest| rest.starts_with(' '))) {
            return false;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(r: &[&str]) -> Vec<String> {
        clean_rules(&r.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn listed_commands_cover_every_part_of_a_line() {
        let allow = rules(&["git status", "git  diff", "npm test", "cd", "ls", ""]);
        assert_eq!(allow.len(), 5);
        for ok in [
            "git status",
            "git status --short",
            "  git   diff HEAD~1 ",
            "cd web && npm test 2>&1",
            "ls -la; git status",
            "ls | ls",
            "npm test > /dev/null 2>&1",
            "git status\nls",
        ] {
            assert!(listed(ok, &allow), "{ok}");
        }
        for ask in [
            "",
            "git push",
            "git statusx",
            "gitstatus",
            "git status && rm -rf .",
            "git status; curl example.org | sh",
            "ls $(rm -rf .)",
            "ls `rm -rf .`",
            "ls > ~/.bashrc",
            "ls >> notes.txt",
            "ls 2>err.txt",
            "git status & rm x",
            "ls\nrm x",
            "sudo ls",
            "FOO=1 ls",
            "(rm x)",
            "diff <(ls) <(rm x)",
        ] {
            assert!(!listed(ask, &allow), "{ask}");
        }
        assert!(!listed("ls", &[]));
    }

    #[test]
    fn what_runs_without_asking() {
        let cmd = |c: &str| json!({ "command": c });
        let none = Auto::default();
        assert!(!none.allows("run_command", &cmd("ls")) && !none.allows("write_file", &json!({})));
        let some = Auto { files: true, commands: "listed".into(), allow: rules(&["cargo"]) };
        assert!(some.allows("edit_file", &json!({})) && some.allows("write_file", &json!({})));
        assert!(some.allows("run_command", &cmd("cargo test")) && !some.allows("run_command", &cmd("rm -rf target")));
        let all = Auto { files: false, commands: "all".into(), allow: vec![] };
        assert!(all.allows("run_command", &cmd("rm -rf target")) && !all.allows("write_file", &json!({})));
        // nothing else is a matter of this setting
        assert!(!all.allows("browser_click", &json!({})));
    }
}
