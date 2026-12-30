//! Native Unix process discovery and detached supervisor launch for interactive server control.
use super::StoppedService;
use crate::supervisor::process::{config_argument, service_args};
use anyhow::{Context, Result, bail};
#[cfg(target_os = "linux")]
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::ffi::OsStringExt,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
struct LinuxProcess {
    pid: u32,
    parent: u32,
    start: u64,
}

/// Parses `(parent_pid, start_ticks)` from a Linux `/proc/<pid>/stat` line,
/// returning `None` for zombies (`Z`), dead processes (`X`), or malformed lines.
pub(crate) fn parse_proc_stat_line(raw: &str) -> Option<(u32, u64)> {
    let rparen = raw.rfind(')')?;
    let fields: Vec<&str> = raw.get(rparen + 2..)?.split_whitespace().collect();
    if matches!(fields.first().copied(), Some("Z" | "X")) {
        return None;
    }
    let parent = fields.get(1)?.parse::<u32>().ok()?;
    let start = fields.get(19)?.parse::<u64>().ok()?;
    Some((parent, start))
}

/// Splits a NUL-delimited Linux `/proc/<pid>/cmdline` buffer into non-empty argument slices.
pub(crate) fn parse_proc_cmdline_slices(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    if bytes.is_empty() {
        return None;
    }
    let parts: Vec<&[u8]> = bytes
        .split(|b| *b == 0)
        .filter(|slice| !slice.is_empty())
        .collect();
    (!parts.is_empty()).then_some(parts)
}

#[cfg(target_os = "linux")]
fn read_proc_stat(pid: u32) -> Option<(u32, u64)> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat_line(&raw)
}

#[cfg(target_os = "linux")]
fn read_proc_cmdline(pid: u32) -> Option<Vec<OsString>> {
    let bytes = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let parts = parse_proc_cmdline_slices(&bytes)?;
    Some(
        parts
            .into_iter()
            .map(|slice| OsString::from_vec(slice.to_vec()))
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn owned_processes(root: &Path, stop_early: bool) -> Result<Vec<(u32, u64, Option<PathBuf>)>> {
    let mut all = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return Ok(Vec::new());
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Some((parent, start)) = read_proc_stat(pid) else {
            continue;
        };
        all.push(LinuxProcess { pid, parent, start });
    }
    let parents: HashMap<u32, u32> = all.iter().map(|p| (p.pid, p.parent)).collect();
    let mut protected = HashSet::new();
    let mut current = std::process::id();
    while current != 0 && protected.insert(current) {
        current = parents.get(&current).copied().unwrap_or(0);
    }

    let mut selected: HashMap<u32, (u64, Option<PathBuf>)> = HashMap::new();
    for proc_info in &all {
        if protected.contains(&proc_info.pid) {
            continue;
        }
        let Ok(image) = fs::read_link(format!("/proc/{}/exe", proc_info.pid)) else {
            continue;
        };
        let Some(args) = read_proc_cmdline(proc_info.pid) else {
            continue;
        };
        let Some(matched) = service_args(root, &image, &args) else {
            continue;
        };
        let cfg = config_argument(matched);
        selected.insert(proc_info.pid, (proc_info.start, cfg));
        if stop_early {
            return Ok(vec![(proc_info.pid, proc_info.start, None)]);
        }
    }

    while !selected.is_empty() {
        let before = selected.len();
        for proc_info in &all {
            if selected.contains_key(&proc_info.pid) || protected.contains(&proc_info.pid) {
                continue;
            }
            if let Some(&(parent_start, _)) = selected.get(&proc_info.parent)
                && proc_info.start >= parent_start
            {
                selected.insert(proc_info.pid, (proc_info.start, None));
            }
        }
        if selected.len() == before {
            break;
        }
    }

    let mut result: Vec<_> = selected
        .into_iter()
        .map(|(pid, (start, cfg))| (pid, start, cfg))
        .collect();
    result.sort_unstable_by_key(|(_, start, _)| *start);
    Ok(result)
}

pub(crate) fn running(root: &Path) -> Result<bool> {
    #[cfg(target_os = "linux")]
    {
        Ok(!owned_processes(root, true)?.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        Ok(false)
    }
}

pub(crate) fn stop(root: &Path) -> Result<Option<StoppedService>> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        Ok(None)
    }
    #[cfg(target_os = "linux")]
    {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut stopped_any = false;
        let mut recorded_config = None;
        for _ in 0..3 {
            let processes = owned_processes(root, false)?;
            if processes.is_empty() {
                return Ok(stopped_any.then_some(StoppedService {
                    config: recorded_config,
                }));
            }
            stopped_any = true;
            if recorded_config.is_none() {
                recorded_config = processes.iter().find_map(|(_, _, cfg)| cfg.clone());
            }
            for &(pid, start, _) in &processes {
                // Verify start time immediately before signaling to prevent PID-reuse races.
                if read_proc_stat(pid).is_some_and(|(_, current)| current == start) {
                    let raw_pid = pid as libc::pid_t;
                    if raw_pid > 0 {
                        // SAFETY: `raw_pid` is positive and matches the checked process start time.
                        let rc = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
                        if rc != 0 {
                            let err = std::io::Error::last_os_error();
                            if err.raw_os_error() != Some(libc::ESRCH) {
                                return Err(err)
                                    .context("An MCP server process could not be stopped");
                            }
                        }
                    }
                }
            }
            for &(pid, start, _) in &processes {
                while read_proc_stat(pid).is_some_and(|(_, current)| current == start) {
                    if Instant::now() >= deadline {
                        bail!("The MCP server did not stop within 15 seconds");
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        if !owned_processes(root, true)?.is_empty() {
            bail!("The MCP server continued spawning child processes; checkout is not quiescent");
        }
        Ok(stopped_any.then_some(StoppedService {
            config: recorded_config,
        }))
    }
}

pub(crate) fn start(root: &Path, env_file: &Path, loaded_env: &[String]) -> Result<u32> {
    use std::os::unix::process::CommandExt;

    let exe = std::env::current_exe().context("Cannot locate current executable")?;
    let mut command = Command::new(&exe);
    for name in loaded_env {
        command.env_remove(name);
    }
    command
        .arg("supervise")
        .arg("--config")
        .arg(env_file)
        .current_dir(root)
        .env("MCP_TRANSPORT", "http")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = command
        .spawn()
        .context("Could not start the native supervisor")?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name("supervisor-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::{parse_proc_cmdline_slices, parse_proc_stat_line};

    #[test]
    fn parse_proc_stat_handles_parens_spaces_and_zombies() {
        let mut fields = vec!["0"; 24];
        fields[0] = "S";
        fields[1] = "42";
        fields[19] = "987654";
        let alive = format!("1234 (Numera (mcp)) {}", fields.join(" "));
        assert_eq!(parse_proc_stat_line(&alive), Some((42, 987654)));

        fields[0] = "Z";
        let zombie = format!("1234 (Numera (mcp)) {}", fields.join(" "));
        assert_eq!(parse_proc_stat_line(&zombie), None);

        fields[0] = "X";
        let dead = format!("1234 (proc) {}", fields.join(" "));
        assert_eq!(parse_proc_stat_line(&dead), None);

        assert_eq!(parse_proc_stat_line("truncated"), None);
    }

    #[test]
    fn parse_proc_cmdline_splits_nul_delimited_arguments() {
        assert_eq!(parse_proc_cmdline_slices(b""), None);
        assert_eq!(parse_proc_cmdline_slices(b"\0\0"), None);
        assert_eq!(
            parse_proc_cmdline_slices(b"/bin/numera\0serve\0--http\0"),
            Some(vec![
                b"/bin/numera".as_slice(),
                b"serve".as_slice(),
                b"--http".as_slice(),
            ])
        );
    }
}
