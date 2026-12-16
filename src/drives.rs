use std::collections::HashMap;
use std::ffi::CString;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use crate::models::MountedDrive;

const PSEUDO_FS_TYPES: &[&str] = &[
    "tmpfs",
    "devtmpfs",
    "squashfs",
    "proc",
    "sysfs",
    "overlay",
    "efivarfs",
    "cgroup",
    "cgroup2",
    "pstore",
    "securityfs",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "ramfs",
    "autofs",
    "rpc_pipefs",
    "binfmt_misc",
    "bpf",
];

const IGNORED_MOUNT_PREFIXES: &[&str] = &["/boot", "/dev", "/proc", "/sys", "/run/user", "/snap"];

fn is_valid_mount(mount_point: Option<&str>, fs_type: Option<&str>) -> bool {
    let mp = match mount_point {
        Some(m) if !m.is_empty() && m != "[SWAP]" => m,
        _ => return false,
    };
    if let Some(fs) = fs_type {
        let lower = fs.to_lowercase();
        if PSEUDO_FS_TYPES.iter().any(|p| *p == lower) {
            return false;
        }
    }
    for prefix in IGNORED_MOUNT_PREFIXES {
        if mp == *prefix || mp.starts_with(&format!("{prefix}/")) {
            return false;
        }
    }
    true
}

pub fn statvfs_sizes(mount_point: &str) -> (u64, u64) {
    let Ok(c_path) = CString::new(mount_point) else {
        return (0, 0);
    };
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c_path.as_ptr(), &mut st) == 0 {
            let frsize = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
            let total = st.f_blocks.saturating_mul(frsize);
            let free = st.f_bavail.saturating_mul(frsize);
            return (total, free);
        }
    }
    (0, 0)
}

#[derive(Debug, Deserialize)]
struct LsblkResponse {
    #[serde(default)]
    blockdevices: Vec<LsblkNode>,
}

#[derive(Debug, Deserialize)]
struct LsblkNode {
    name: Option<String>,
    label: Option<String>,
    uuid: Option<String>,
    mountpoint: Option<String>,
    mountpoints: Option<Vec<Option<String>>>,
    fstype: Option<String>,
    size: Option<serde_json::Value>,
    rm: Option<serde_json::Value>,
    #[serde(default)]
    children: Vec<LsblkNode>,
}

fn val_is_true(v: &Option<serde_json::Value>) -> bool {
    match v {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0) != 0,
        Some(serde_json::Value::String(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn val_as_u64(v: &Option<serde_json::Value>) -> u64 {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn flatten_lsblk_nodes(nodes: &[LsblkNode], parent_rm: bool, out: &mut Vec<MountedDrive>) {
    for node in nodes {
        let rm = val_is_true(&node.rm) || parent_rm;
        let fs_type = node.fstype.clone().unwrap_or_default();
        let label = node.label.as_deref().unwrap_or("").trim().to_string();
        let uuid = node.uuid.as_deref().unwrap_or("").trim().to_string();
        let name = node.name.as_deref().unwrap_or("");
        let device = if !name.is_empty() && !name.starts_with('/') {
            format!("/dev/{name}")
        } else {
            name.to_string()
        };

        let mut mounts: Vec<String> = Vec::new();
        if let Some(ref mps) = node.mountpoints {
            for m in mps.iter().flatten() {
                if !m.is_empty() {
                    mounts.push(m.clone());
                }
            }
        } else if let Some(ref mp) = node.mountpoint {
            if !mp.is_empty() {
                mounts.push(mp.clone());
            }
        }

        for mp in mounts {
            if !is_valid_mount(Some(&mp), Some(&fs_type)) {
                continue;
            }
            let (mut total_bytes, free_bytes) = statvfs_sizes(&mp);
            if total_bytes == 0 {
                total_bytes = val_as_u64(&node.size);
            }
            out.push(MountedDrive {
                device: device.clone(),
                label: label.clone(),
                uuid: uuid.clone(),
                mount_point: mp,
                fs_type: fs_type.clone(),
                total_bytes,
                free_bytes,
                removable: rm,
            });
        }

        if !node.children.is_empty() {
            flatten_lsblk_nodes(&node.children, rm, out);
        }
    }
}

pub fn list_mounted_drives() -> Vec<MountedDrive> {
    for cols in [
        "NAME,LABEL,UUID,MOUNTPOINT,MOUNTPOINTS,FSTYPE,SIZE,RM,TYPE",
        "NAME,LABEL,UUID,MOUNTPOINT,FSTYPE,SIZE,RM,TYPE",
    ] {
        let Ok(out) = Command::new("lsblk")
            .args(["-J", "-b", "-o", cols])
            .output()
        else {
            continue;
        };
        if out.status.success() {
            if let Ok(parsed) = serde_json::from_slice::<LsblkResponse>(&out.stdout) {
                let mut raw = Vec::new();
                flatten_lsblk_nodes(&parsed.blockdevices, false, &mut raw);
                let mut by_mp: HashMap<String, MountedDrive> = HashMap::new();
                for d in raw {
                    let replace = match by_mp.get(&d.mount_point) {
                        None => true,
                        Some(prev) => !d.uuid.is_empty() && prev.uuid.is_empty(),
                    };
                    if replace {
                        by_mp.insert(d.mount_point.clone(), d);
                    }
                }
                let mut list: Vec<MountedDrive> = by_mp.into_values().collect();
                list.sort_by(|a, b| {
                    let a_ext = a.removable
                        || a.mount_point.starts_with("/run/media")
                        || a.mount_point.starts_with("/mnt")
                        || a.mount_point.starts_with("/media");
                    let b_ext = b.removable
                        || b.mount_point.starts_with("/run/media")
                        || b.mount_point.starts_with("/mnt")
                        || b.mount_point.starts_with("/media");
                    (!a_ext)
                        .cmp(&(!b_ext))
                        .then_with(|| {
                            a.display_name()
                                .to_lowercase()
                                .cmp(&b.display_name().to_lowercase())
                        })
                        .then_with(|| a.mount_point.cmp(&b.mount_point))
                });
                return list;
            }
        }
    }
    fallback_proc_mounts()
}

fn fallback_proc_mounts() -> Vec<MountedDrive> {
    let Ok(content) = std::fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut drives = Vec::new();
    for line in content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let device = parts[0];
        let mp = parts[1].replace("\\040", " ");
        let fs_type = parts[2];
        if seen.contains(&mp) || !is_valid_mount(Some(&mp), Some(fs_type)) {
            continue;
        }
        seen.insert(mp.clone());
        let (total, free) = statvfs_sizes(&mp);
        let removable = mp.starts_with("/run/media") || mp.starts_with("/mnt") || mp.starts_with("/media");
        drives.push(MountedDrive {
            device: device.to_string(),
            label: String::new(),
            uuid: String::new(),
            mount_point: mp,
            fs_type: fs_type.to_string(),
            total_bytes: total,
            free_bytes: free,
            removable,
        });
    }
    drives
}

#[derive(Debug, Deserialize)]
struct FindmntResponse {
    #[serde(default)]
    filesystems: Vec<FindmntFs>,
}

#[derive(Debug, Deserialize)]
struct FindmntFs {
    target: Option<String>,
    source: Option<String>,
    fstype: Option<String>,
    uuid: Option<String>,
    label: Option<String>,
}

pub fn resolve_drive_for_path(path: &Path) -> Option<MountedDrive> {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if let Ok(out) = Command::new("findmnt")
        .args([
            "-J",
            "-T",
            &resolved.to_string_lossy(),
            "-o",
            "TARGET,SOURCE,FSTYPE,UUID,LABEL",
        ])
        .output()
    {
        if out.status.success() {
            if let Ok(parsed) = serde_json::from_slice::<FindmntResponse>(&out.stdout) {
                if let Some(fs) = parsed.filesystems.into_iter().next() {
                    let mp = fs.target.unwrap_or_default();
                    let stat_target = if mp.is_empty() {
                        resolved.to_string_lossy().to_string()
                    } else {
                        mp.clone()
                    };
                    let (total, free) = statvfs_sizes(&stat_target);
                    let removable = mp.starts_with("/run/media")
                        || mp.starts_with("/mnt")
                        || mp.starts_with("/media");
                    return Some(MountedDrive {
                        device: fs.source.unwrap_or_default(),
                        label: fs.label.as_deref().unwrap_or("").trim().to_string(),
                        uuid: fs.uuid.as_deref().unwrap_or("").trim().to_string(),
                        mount_point: mp,
                        fs_type: fs.fstype.unwrap_or_default(),
                        total_bytes: total,
                        free_bytes: free,
                        removable,
                    });
                }
            }
        }
    }

    let target_str = resolved.to_string_lossy();
    let mut best: Option<MountedDrive> = None;
    let mut best_len: isize = -1;
    for drive in list_mounted_drives() {
        let mp = drive.mount_point.trim_end_matches('/');
        let mp_cmp = if mp.is_empty() { "/" } else { mp };
        let matches = target_str == mp_cmp
            || (mp_cmp == "/" && target_str.starts_with('/'))
            || target_str.starts_with(&format!("{mp_cmp}/"));
        if matches && (mp_cmp.len() as isize) > best_len {
            best_len = mp_cmp.len() as isize;
            best = Some(drive);
        }
    }
    best
}
