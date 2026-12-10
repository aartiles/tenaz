//! Reading the process table: the rows of `ps` and the working
//! directories `lsof` gives, for [`super::sweep`] (ADR 0031).

use std::path::PathBuf;
use std::time::Duration;

use super::ProcessRow;

/// The columns [`parse_ps`] reads, for `ps -A -o`.
pub const PS_COLUMNS: &str = "pid=,ppid=,pgid=,uid=,etime=,tty=,comm=";

/// The rows of `ps -A -o` [`PS_COLUMNS`]; a line that does not parse is
/// skipped. The name is the file name of the rest of the line, which may
/// hold spaces.
pub fn parse_ps(text: &str) -> Vec<ProcessRow> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let mut number = || fields.next()?.parse::<u32>().ok();
            let (pid, ppid, pgid, uid) = (number()?, number()?, number()?, number()?);
            let age = parse_etime(fields.next()?)?;
            let terminal = !matches!(fields.next()?, "?" | "??");
            let command = fields.collect::<Vec<_>>().join(" ");
            let name = command.rsplit('/').next().unwrap_or_default().to_owned();
            Some(ProcessRow {
                pid,
                ppid,
                pgid,
                uid,
                age,
                terminal,
                name,
            })
        })
        .collect()
}

/// `ps`'s elapsed time, `[[dd-]hh:]mm:ss`.
pub fn parse_etime(text: &str) -> Option<Duration> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let parts = clock
        .split(':')
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let (hours, minutes, seconds) = match parts[..] {
        [m, s] => (0, m, s),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    Some(Duration::from_secs(
        ((days * 24 + hours) * 60 + minutes) * 60 + seconds,
    ))
}

/// The working directories in `lsof -a -d cwd -Fpn -p ...` output: a `p`
/// line names a process, the `n` line after it its directory.
pub fn parse_lsof_cwds(text: &str) -> Vec<(u32, PathBuf)> {
    let mut found = Vec::new();
    let mut pid = None;
    for line in text.lines() {
        if let Some(number) = line.strip_prefix('p') {
            pid = number.parse::<u32>().ok();
        } else if let (Some(path), Some(p)) = (line.strip_prefix('n'), pid) {
            found.push((p, PathBuf::from(path)));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of Tenaz's user, `age` seconds old, with no terminal.
    fn row(pid: u32, ppid: u32, pgid: u32, age: u64) -> ProcessRow {
        ProcessRow {
            pid,
            ppid,
            pgid,
            uid: 501,
            age: Duration::from_secs(age),
            terminal: false,
            name: "node".to_owned(),
        }
    }

    #[test]
    fn parses_ps_rows_and_skips_the_rest() {
        let text = "    1     0     1     0 15-04:45:15 ??       /sbin/launchd\n  159 98599 98599   501    06:15:45 ttys003  /Applications/1Password Helper (Renderer)\nPID PPID\n  7 1 7 501 00:03 ? systemd\n";
        assert_eq!(
            parse_ps(text),
            vec![
                ProcessRow {
                    uid: 0,
                    name: "launchd".to_owned(),
                    ..row(1, 0, 1, ((15 * 24 + 4) * 60 + 45) * 60 + 15)
                },
                ProcessRow {
                    terminal: true,
                    name: "1Password Helper (Renderer)".to_owned(),
                    ..row(159, 98_599, 98_599, (6 * 60 + 15) * 60 + 45)
                },
                ProcessRow {
                    name: "systemd".to_owned(),
                    ..row(7, 1, 7, 3)
                },
            ]
        );
    }

    #[test]
    fn parses_elapsed_times() {
        assert_eq!(parse_etime("00:03"), Some(Duration::from_secs(3)));
        assert_eq!(parse_etime("01:02:03"), Some(Duration::from_secs(3_723)));
        assert_eq!(
            parse_etime("2-00:00:01"),
            Some(Duration::from_secs(172_801))
        );
        for bad in ["", "3", "a:b", "1:2:3:4", "x-00:01"] {
            assert_eq!(parse_etime(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_lsof_working_directories() {
        let text = "p99385\nfcwd\nn/private/tmp\np12\nfcwd\nn/Users/me/my project\n";
        assert_eq!(
            parse_lsof_cwds(text),
            vec![
                (99_385, PathBuf::from("/private/tmp")),
                (12, PathBuf::from("/Users/me/my project")),
            ]
        );
    }
}
