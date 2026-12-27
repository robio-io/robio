// SPDX-License-Identifier: MPL-2.0
//! On-demand leader snapshots and opt-in process group accounting.
#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub resident_bytes: u64,
    pub cpu_micros: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Member {
    pub pid: u32,
    pub started: u64,
    pub usage: Usage,
}
pub(super) const MAX_GROUP: usize = 1024;

#[cfg(target_os = "macos")]
pub(super) fn sample(pid: u32) -> Option<Usage> {
    member(pid, None).map(|m| m.usage)
}
#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc exposes the system Mach timebase without extra dependencies.
fn member(pid: u32, group: Option<u32>) -> Option<Member> {
    use nix::libc;
    use std::mem::MaybeUninit;
    let mut data = MaybeUninit::<libc::proc_taskallinfo>::uninit();
    let size = size_of::<libc::proc_taskallinfo>() as i32;
    // SAFETY: the task-info flavor matches the allocated buffer and size.
    // Read only a complete result. Process termination can short-circuit this.
    let n = unsafe {
        libc::proc_pidinfo(
            pid.try_into().ok()?,
            libc::PROC_PIDTASKALLINFO,
            0,
            data.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: base is writable and proc_pidinfo initialized the full struct.
    let all = unsafe { data.assume_init() };
    if all.pbsd.pbi_pid != pid || group.is_some_and(|g| g != all.pbsd.pbi_pgid) {
        return None;
    }
    let info = all.ptinfo;
    if unsafe { libc::mach_timebase_info(&mut base) } != 0 || base.denom == 0 {
        return None;
    }
    let ticks = u128::from(info.pti_total_user) + u128::from(info.pti_total_system);
    Some(Member {
        pid,
        started: all.pbsd.pbi_start_tvsec * 1_000_000 + all.pbsd.pbi_start_tvusec,
        usage: Usage {
            resident_bytes: info.pti_resident_size,
            cpu_micros: (ticks * u128::from(base.numer) / u128::from(base.denom) / 1_000)
                .try_into()
                .ok()?,
        },
    })
}

#[cfg(target_os = "macos")]
pub(super) fn group(id: u32, out: &mut Vec<Member>) -> std::io::Result<()> {
    use nix::libc;
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0i32; MAX_GROUP + 1];
    // SAFETY: proc_listpids receives the writable array's size in bytes.
    // The extra slot detects a truncated process group.
    let bytes = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            id,
            pids.as_mut_ptr().cast(),
            size_of_val(&pids) as i32,
        )
    };
    if bytes <= 0 || !(bytes as usize).is_multiple_of(size_of::<i32>()) {
        return Err(std::io::Error::other("missing process group"));
    }
    let count = bytes as usize / size_of::<i32>();
    if count > MAX_GROUP {
        return Err(std::io::Error::other(
            "worker group exceeds sampling capacity",
        ));
    }
    for &pid in &pids[..count] {
        if pid <= 0 {
            continue;
        }
        if let Some(sample) = member(pid as u32, Some(id)) {
            out.push(sample);
        } else if in_group(pid, id) {
            return Err(std::io::Error::other("worker usage unavailable"));
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn in_group(pid: i32, id: u32) -> bool {
    // SAFETY: getpgid takes a positive numeric PID, no memory arguments.
    (unsafe { nix::libc::getpgid(pid) }) == id as i32
}

#[cfg(target_os = "linux")]
pub(super) fn sample(pid: u32) -> Option<Usage> {
    use nix::libc;
    // SAFETY: sysconf takes only a selector. An unavailable value is negative.
    let hz = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    let data = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&data, hz, page, pid, None).map(|m| m.usage)
}

#[cfg(any(target_os = "linux", test))]
fn parse_stat(data: &[u8], hz: u64, page: u64, pid: u32, group: Option<u32>) -> Option<Member> {
    // The comm field can contain spaces, non-UTF8, newlines and parentheses.
    // After its last ')' the first token is field 3 (state).
    let start = data.iter().rposition(|v| *v == b')')? + 1;
    let mut fields = std::str::from_utf8(&data[start..])
        .ok()?
        .split_ascii_whitespace();
    let pgid: u32 = fields.nth(2)?.parse().ok()?;
    if group.is_some_and(|g| g != pgid) {
        return None;
    }
    let user: u64 = fields.nth(8)?.parse().ok()?; // 14 utime
    let system: u64 = fields.next()?.parse().ok()?; // 15 stime
    let started = fields.nth(6)?.parse().ok()?; // 22 starttime
    let rss: u64 = fields.nth(1)?.parse().ok()?; // 24 rss
    let micros = (u128::from(user) + u128::from(system)) * 1_000_000;
    Some(Member {
        pid,
        started,
        usage: Usage {
            resident_bytes: rss.checked_mul(page)?,
            cpu_micros: micros.checked_div(u128::from(hz))?.try_into().ok()?,
        },
    })
}

#[cfg(target_os = "linux")]
pub(super) fn group(id: u32, out: &mut Vec<Member>) -> std::io::Result<()> {
    proc_group(std::path::Path::new("/proc"), id, out)
}

#[cfg(any(target_os = "linux", all(target_os = "macos", test)))]
fn proc_group(root: &std::path::Path, id: u32, out: &mut Vec<Member>) -> std::io::Result<()> {
    use nix::libc;
    use std::{fs, io};
    // SAFETY: sysconf takes only a selector. An unavailable value is negative.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if hz <= 0 || page <= 0 {
        return Err(io::Error::other("invalid system accounting units"));
    }
    // Skip unrelated processes before reading any accounting data. Verify
    // the group again in the snapshot in case a PID was reused.
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        if pid <= 0 || !in_group(pid, id) {
            continue;
        }
        if out.len() >= MAX_GROUP {
            return Err(io::Error::other("worker group exceeds sampling capacity"));
        }
        if let Some(m) = fs::read(entry.path().join("stat"))
            .ok()
            .and_then(|stat| parse_stat(&stat, hz as u64, page as u64, pid as u32, Some(id)))
        {
            out.push(m);
        } else if in_group(pid, id) {
            return Err(io::Error::other("worker usage unavailable"));
        }
    }
    Ok(())
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn group(_: u32, _: &mut Vec<Member>) -> std::io::Result<()> {
    Err(std::io::Error::other("worker group accounting unavailable"))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn sample(_: u32) -> Option<Usage> {
    None
}

#[test]
fn linux_stat_handles_opaque_names_and_excludes_child_cpu() {
    let data =
        b"18 (game \xff)\n()) S 4 5 6 7 8 9 10 11 12 13 21 8 1000 2000 18 19 20 21 22 23 101 25";
    let m = parse_stat(data, 100, 4096, 18, Some(5)).unwrap();
    assert_eq!((m.pid, m.started), (18, 22));
    assert!(parse_stat(data, 100, 4096, 18, Some(2)).is_none());
    let usage = m.usage;
    assert_eq!(usage.cpu_micros, 290000);
    assert_eq!(usage.resident_bytes, 101 * 4096);
    assert!(parse_stat(&data[..30], 100, 4096, 18, None).is_none());
    assert!(parse_stat(data, 0, 4096, 18, None).is_none());
    assert!(parse_stat(data, 100, u64::MAX, 18, None).is_none());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn proc_group_filters_foreign_and_missing_processes_and_checks_membership() {
    use std::fs;
    let pid = std::process::id();
    // SAFETY: 0 selects the caller's process group.
    let group = unsafe { nix::libc::getpgid(0) } as u32;
    let root = std::env::temp_dir().join(format!("robio proc fixture {pid}"));
    fs::create_dir(&root).unwrap();
    let proc = root.join(pid.to_string());
    fs::create_dir(&proc).unwrap();
    fs::create_dir(root.join("self")).unwrap();
    fs::create_dir(root.join("2147483647")).unwrap();
    let write = |pgid| {
        fs::write(proc.join("stat"),format!("{pid} (game) S 4 {pgid} 6 7 8 9 10 11 12 13 21 8 1000 2000 18 19 20 21 22 23 101 25")).unwrap()
    };
    write(group);
    let mut members = Vec::new();
    proc_group(&root, group, &mut members).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].pid, pid);
    assert_eq!(members[0].started, 22);
    assert!(members[0].usage.resident_bytes > 0 && members[0].usage.cpu_micros > 0);
    members.clear();
    proc_group(&root, group + 1, &mut members).unwrap();
    assert!(members.is_empty());
    write(group + 1);
    assert!(proc_group(&root, group, &mut members).is_err());
    fs::remove_dir_all(root).unwrap();
}
