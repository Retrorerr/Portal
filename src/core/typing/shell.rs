//! Suggestions for a command line: what this user ran before and the programs there are.

use std::collections::{HashMap, HashSet, VecDeque};

const KEEP_LINES: usize = 2000;
const MAX_LINE: usize = 400;

#[derive(Debug, Default)]
pub struct Shell {
    /// Each line once, the latest last.
    history: VecDeque<String>,
    /// Sorted names of programs.
    programs: Vec<String>,
    hidden: HashSet<String>,
}

impl Shell {
    pub fn set_history(&mut self, lines: impl IntoIterator<Item = String>) {
        self.history.clear();
        for line in lines {
            self.ran(&line);
        }
    }

    pub fn set_programs(&mut self, mut programs: Vec<String>) {
        programs.sort_unstable();
        programs.dedup();
        self.programs = programs;
    }

    /// A line was entered.
    pub fn ran(&mut self, line: &str) {
        // A leading space asks shells to forget a line. So does Portal.
        if line.starts_with(' ') {
            return;
        }
        let line = line.trim();
        if count(line) < 2 || line.len() > MAX_LINE || line.contains('\n') || holds_secret(line) {
            return;
        }
        if self.history.back().is_some_and(|last| last == line) {
            return;
        }
        if let Some(at) = self.history.iter().rposition(|old| old == line) {
            self.history.remove(at);
        }
        self.history.push_back(line.to_owned());
        if self.history.len() > KEEP_LINES {
            self.history.pop_front();
        }
    }

    pub fn forget(&mut self, line: &str) {
        self.history.retain(|old| !old.starts_with(line));
        self.hidden.insert(line.to_owned());
    }

    /// The last line run that goes on from `line`, then the words that came next, then programs.
    pub fn suggest(&self, line: &str, limit: usize) -> Vec<String> {
        let line = last_command(line);
        let mut found: Vec<String> = Vec::new();
        let mut add = |text: String| {
            if found.len() < limit && !self.hidden.contains(&text) && !found.contains(&text) {
                found.push(text);
            }
        };
        let matching = || {
            self.history
                .iter()
                .rev()
                .filter(|old| old.len() > line.len() && old.starts_with(line))
        };
        if !line.is_empty() {
            for old in matching().take(2) {
                add(old.clone());
            }
        }
        // How far each possible next word reaches, by how often and how lately it was used.
        let mut words: HashMap<&str, (f32, usize)> = HashMap::new();
        for (age, old) in matching().enumerate() {
            let rest = &old[line.len()..];
            let begin = rest.len() - rest.trim_start().len();
            let end = rest[begin..]
                .find(char::is_whitespace)
                .map_or(old.len(), |at| line.len() + begin + at);
            let entry = words.entry(&old[..end]).or_insert((0.0, age));
            // Dropping by half every 60 lines.
            entry.0 += (-(age as f32) / 87.0).exp();
        }
        let mut words: Vec<_> = words.into_iter().collect();
        words.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0).then(a.1 .1.cmp(&b.1 .1)));
        for (text, _) in words.into_iter().take(limit) {
            add(text.to_owned());
        }
        if !line.is_empty() && !line.contains(char::is_whitespace) {
            let from = self
                .programs
                .partition_point(|program| program.as_str() < line);
            let mut programs: Vec<_> = self.programs[from..]
                .iter()
                .take_while(|program| program.starts_with(line))
                .filter(|program| program.len() > line.len())
                .collect();
            // `ls` before `lsattr`.
            programs.sort_by_key(|program| program.len());
            for program in programs.into_iter().take(limit) {
                add(program.clone());
            }
        }
        found
    }

    /// What is left to type of `picked` after `line`.
    pub fn rest(&self, line: &str, picked: &str) -> String {
        picked
            .strip_prefix(last_command(line))
            .unwrap_or(picked)
            .to_owned()
    }
}

/// The command being typed: after a pipe or a separator another begins.
fn last_command(line: &str) -> &str {
    let start = ["&&", "||", "|", ";"]
        .iter()
        .filter_map(|mark| line.rfind(mark).map(|at| at + mark.len()))
        .max()
        .unwrap_or(0);
    line[start..].trim_start()
}

fn count(text: &str) -> usize {
    text.chars().count()
}

/// Lines that often carry a password or a key are not kept.
fn holds_secret(line: &str) -> bool {
    let lower = line.to_lowercase();
    [
        "password",
        "passwd=",
        "passphrase",
        "secret",
        "token",
        "api_key",
        "apikey",
        "bearer ",
        "private_key",
        "authorization:",
    ]
    .iter()
    .any(|mark| lower.contains(mark))
}

/// The lines of a bash, zsh or fish history file, oldest first.
pub fn read_history(text: &str) -> Vec<String> {
    let fish = text.lines().any(|line| line.starts_with("- cmd: "));
    text.lines()
        .filter_map(|line| {
            if fish {
                // fish writes a newline inside a command as \n.
                line.strip_prefix("- cmd: ")
                    .filter(|line| !line.contains("\\n"))
            } else if let Some(entry) = line.strip_prefix(": ") {
                // zsh with times: `: 1700000000:0;command`
                match entry.split_once(';') {
                    Some((times, command))
                        if times.chars().all(|ch| ch.is_ascii_digit() || ch == ':') =>
                    {
                        Some(command)
                    }
                    _ => Some(line),
                }
            } else if line
                .strip_prefix('#')
                .is_some_and(|time| !time.is_empty() && time.chars().all(|ch| ch.is_ascii_digit()))
            {
                // bash with times
                None
            } else {
                Some(line)
            }
        })
        .filter(|line| !line.trim().is_empty() && !line.ends_with('\\'))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(lines: &[&str]) -> Shell {
        let mut shell = Shell::default();
        shell.set_history(lines.iter().map(|line| (*line).to_owned()));
        shell.set_programs(
            ["git", "ls", "lsattr", "lsblk", "htop", "grep"]
                .map(String::from)
                .to_vec(),
        );
        shell
    }

    #[test]
    fn the_latest_line_comes_first_then_the_next_words() {
        let shell = shell(&[
            "git commit -m one",
            "git status",
            "git commit -m two",
            "cargo test",
        ]);
        let found = shell.suggest("git ", 8);
        assert_eq!(found[0], "git commit -m two");
        assert_eq!(found[1], "git status");
        assert!(found.contains(&"git commit".to_owned()));
        assert_eq!(shell.rest("git ", "git status"), "status");
    }

    #[test]
    fn programs_complete_the_first_word_shortest_first() {
        let shell = shell(&[]);
        assert_eq!(shell.suggest("l", 8), ["ls", "lsblk", "lsattr"]);
        assert!(shell.suggest("echo l", 8).is_empty());
        assert_eq!(shell.suggest("cat x | gr", 8), ["grep"]);
        assert_eq!(shell.rest("cat x | gr", "grep"), "ep");
    }

    #[test]
    fn an_empty_line_offers_what_is_run_most() {
        let shell = shell(&["ls", "git status", "git push", "git log"]);
        assert_eq!(shell.suggest("", 1), ["git"]);
    }

    #[test]
    fn secrets_and_hidden_lines_are_not_kept() {
        let mut shell = shell(&["export API_KEY=1234", " hidden thing", "git push"]);
        assert!(shell.suggest("ex", 8).is_empty());
        assert!(shell.suggest("hid", 8).is_empty());
        shell.forget("git push");
        assert_eq!(shell.suggest("gi", 8), ["git"]);
    }

    #[test]
    fn history_files_of_every_shell_read_alike() {
        assert_eq!(
            read_history("- cmd: ls -la\n  when: 17\n- cmd: git log\n  when: 18\n"),
            ["ls -la", "git log"]
        );
        assert_eq!(
            read_history(": 1700000000:0;ls -la\ngit log\n"),
            ["ls -la", "git log"]
        );
        assert_eq!(
            read_history("#1700000000\nls -la\n# note\n"),
            ["ls -la", "# note"]
        );
    }
}
