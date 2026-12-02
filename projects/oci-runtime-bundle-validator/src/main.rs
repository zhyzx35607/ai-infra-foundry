use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process,
};

const MAX_CONFIG: u64 = 4 * 1024 * 1024;
const MAX_POLICY: u64 = 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    #[serde(default)]
    oci_version: Option<String>,
    #[serde(default)]
    process: Option<Process>,
    #[serde(default)]
    root: Option<Root>,
    #[serde(default)]
    mounts: Vec<Mount>,
    #[serde(default)]
    linux: Option<Linux>,
}
#[derive(Debug, Deserialize)]
struct Process {
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    user: Option<User>,
    #[serde(default)]
    capabilities: Option<Capabilities>,
    #[serde(default)]
    no_new_privileges: bool,
}
#[derive(Debug, Deserialize)]
struct User {
    uid: u32,
    #[serde(default)]
    gid: u32,
}
#[derive(Debug, Deserialize)]
struct Capabilities {
    #[serde(default)]
    bounding: Vec<String>,
    #[serde(default)]
    effective: Vec<String>,
    #[serde(default)]
    permitted: Vec<String>,
    #[serde(default)]
    inheritable: Vec<String>,
    #[serde(default)]
    ambient: Vec<String>,
}
#[derive(Debug, Deserialize)]
struct Root {
    #[serde(default)]
    path: String,
    #[serde(default)]
    readonly: bool,
}
#[derive(Debug, Deserialize)]
struct Mount {
    #[serde(default)]
    destination: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    options: Vec<String>,
}
#[derive(Debug, Deserialize)]
struct Linux {
    #[serde(default)]
    namespaces: Vec<Namespace>,
    #[serde(default)]
    resources: Option<Resources>,
}
#[derive(Debug, Deserialize)]
struct Namespace {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    path: Option<String>,
}
#[derive(Debug, Deserialize)]
struct Resources {
    #[serde(default)]
    devices: Vec<Device>,
    #[serde(default)]
    memory: Option<Memory>,
}
#[derive(Debug, Deserialize)]
struct Device {
    #[serde(default)]
    allow: bool,
    #[serde(default)]
    access: String,
    #[serde(default)]
    path: String,
}
#[derive(Debug, Deserialize)]
struct Memory {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    swap: Option<i64>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Info,
    Warning,
    Error,
}
#[derive(Clone, Serialize, Deserialize)]
struct Finding {
    id: String,
    severity: Severity,
    path: String,
    message: String,
    rationale: String,
}
#[derive(Serialize)]
struct Report {
    valid: bool,
    findings: Vec<Finding>,
}
#[derive(Deserialize, Default)]
struct Policy {
    #[serde(default)]
    overrides: BTreeMap<String, Severity>,
}

fn add(
    out: &mut Vec<Finding>,
    id: &str,
    sev: Severity,
    path: &str,
    message: &str,
    rationale: &str,
) {
    out.push(Finding {
        id: id.into(),
        severity: sev,
        path: path.into(),
        message: message.into(),
        rationale: rationale.into(),
    });
}
fn validate(s: &Spec) -> Vec<Finding> {
    let mut f = Vec::new();
    if s.oci_version.as_deref().unwrap_or("").is_empty() {
        add(
            &mut f,
            "missing-oci-version",
            Severity::Error,
            "/ociVersion",
            "ociVersion is required",
            "The runtime needs a declared OCI specification version.",
        );
    }
    if s.root.as_ref().map(|r| r.path.is_empty()).unwrap_or(true) {
        add(
            &mut f,
            "missing-root-path",
            Severity::Error,
            "/root/path",
            "root.path is required",
            "A bundle must identify the container root filesystem.",
        );
    }
    if let Some(p) = &s.process {
        if p.args.is_empty() {
            add(
                &mut f,
                "empty-process-args",
                Severity::Error,
                "/process/args",
                "process.args must contain an executable",
                "No process can be started without an argv[0].",
            );
        }
        if p.user
            .as_ref()
            .map(|u| u.uid == 0 || u.gid == 0)
            .unwrap_or(false)
        {
            add(
                &mut f,
                "root-process-user",
                Severity::Warning,
                "/process/user",
                "process runs with uid or gid zero",
                "Root identity increases impact if other isolation controls fail.",
            );
        }
        if p.user.is_none() {
            add(
                &mut f,
                "missing-process-user",
                Severity::Warning,
                "/process/user",
                "process.user is omitted",
                "Explicit uid and gid make privilege identity predictable.",
            );
        }
        if let Some(c) = &p.capabilities {
            for (name, vals) in [
                ("effective", &c.effective),
                ("permitted", &c.permitted),
                ("inheritable", &c.inheritable),
                ("ambient", &c.ambient),
            ] {
                for cap in vals {
                    if !c.bounding.contains(cap) {
                        add(
                            &mut f,
                            "capability-outside-bounding",
                            Severity::Error,
                            &format!("/process/capabilities/{name}"),
                            &format!("{cap} is absent from bounding capabilities"),
                            "A capability set cannot safely exceed the bounding set.",
                        );
                    }
                }
            }
            if c.ambient
                .iter()
                .any(|x| !c.permitted.contains(x) || !c.inheritable.contains(x))
            {
                add(
                    &mut f,
                    "ambient-capability-inconsistent",
                    Severity::Error,
                    "/process/capabilities/ambient",
                    "ambient capabilities must also be permitted and inheritable",
                    "Linux requires ambient capabilities to be present in both sets.",
                );
            }
            if c.effective.iter().any(|x| x == "CAP_SYS_ADMIN") {
                add(
                    &mut f,
                    "sys-admin-capability",
                    Severity::Warning,
                    "/process/capabilities/effective",
                    "CAP_SYS_ADMIN is effective",
                    "This broad capability can undermine container isolation.",
                );
            }
        }
        if !p.no_new_privileges {
            add(
                &mut f,
                "no-new-privileges-disabled",
                Severity::Warning,
                "/process/noNewPrivileges",
                "noNewPrivileges is false",
                "Executables may gain privileges through setuid or file capabilities.",
            );
        }
    } else {
        add(
            &mut f,
            "missing-process",
            Severity::Error,
            "/process",
            "process is required",
            "OCI runtime configuration needs a process object.",
        );
    }
    if let Some(root) = &s.root {
        if !root.readonly {
            add(
                &mut f,
                "writable-rootfs",
                Severity::Warning,
                "/root/readonly",
                "root filesystem is writable",
                "A read-only root limits persistence after compromise.",
            );
        }
    }
    let mut destinations = std::collections::BTreeSet::new();
    for (i, m) in s.mounts.iter().enumerate() {
        let path = format!("/mounts/{i}");
        if !destinations.insert(m.destination.clone()) {
            add(
                &mut f,
                "duplicate-mount-destination",
                Severity::Error,
                &format!("{path}/destination"),
                "mount destination is duplicated",
                "Overlapping mount destinations have order-dependent visibility.",
            );
        }
        if m.destination == "/" {
            add(
                &mut f,
                "mount-over-root",
                Severity::Error,
                &format!("{path}/destination"),
                "mount replaces container root",
                "Replacing root can invalidate expected filesystem isolation.",
            );
        }
        if m.destination == "/proc" && !m.options.iter().any(|x| x == "nosuid") {
            add(
                &mut f,
                "proc-mount-nosuid-missing",
                Severity::Warning,
                &format!("{path}/options"),
                "proc mount lacks nosuid",
                "Set nosuid on proc mounts to reduce privilege escalation paths.",
            );
        }
        if m.kind.as_deref() == Some("bind") && m.source.is_none() {
            add(
                &mut f,
                "bind-source-missing",
                Severity::Error,
                &format!("{path}/source"),
                "bind mount has no source",
                "A bind mount requires an explicit source path.",
            );
        }
        if m.destination.starts_with("/host")
            || m.source
                .as_deref()
                .map(|x| x.starts_with("/var/run/docker.sock") || x == "/")
                .unwrap_or(false)
        {
            add(
                &mut f,
                "host-sensitive-mount",
                Severity::Warning,
                &format!("{path}/source"),
                "mount exposes a host-sensitive path",
                "Host filesystem or runtime socket access can escape container isolation.",
            );
        }
        if m.options.iter().any(|x| x == "rw")
            && (m.destination == "/sys" || m.destination == "/dev")
        {
            add(
                &mut f,
                "sensitive-mount-writable",
                Severity::Error,
                &format!("{path}/options"),
                "sensitive system mount is writable",
                "Writable /sys or /dev gives the workload access to host-facing kernel interfaces.",
            );
        }
    }
    if let Some(l) = &s.linux {
        for (i, n) in l.namespaces.iter().enumerate() {
            if n.kind == "user" && n.path.is_some() {
                add(
                    &mut f,
                    "joined-user-namespace",
                    Severity::Warning,
                    &format!("/linux/namespaces/{i}/path"),
                    "container joins an existing user namespace",
                    "Sharing a user namespace can weaken expected uid isolation.",
                );
            }
        }
        if let Some(r) = &l.resources {
            if r.devices.iter().any(|d| d.allow && d.access.contains('w')) {
                let i = r
                    .devices
                    .iter()
                    .position(|d| d.allow && d.access.contains('w'))
                    .unwrap();
                let path = if r.devices[i].path.is_empty() {
                    "/linux/resources/devices".to_owned()
                } else {
                    format!("/linux/resources/devices/{i}/path")
                };
                add(
                    &mut f,
                    "broad-device-write",
                    Severity::Warning,
                    &path,
                    "device rule permits writes",
                    "Writable device access can expose host hardware or kernel interfaces.",
                );
            }
            if let Some(m) = &r.memory {
                if let (Some(lim), Some(swap)) = (m.limit, m.swap) {
                    if lim >= 0 && swap >= 0 && swap > lim {
                        add(
                            &mut f,
                            "swap-exceeds-memory-limit",
                            Severity::Warning,
                            "/linux/resources/memory/swap",
                            "swap exceeds memory limit",
                            "A high swap allowance can undermine memory pressure expectations.",
                        );
                    }
                }
            }
        }
    }
    f.sort_by(|a, b| (&a.path, &a.id).cmp(&(&b.path, &b.id)));
    f
}
fn read_bounded(p: &Path, max: u64) -> Result<Vec<u8>, String> {
    let m = fs::metadata(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    if m.len() > max {
        return Err(format!("{} exceeds byte limit ({max})", p.display()));
    }
    fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))
}
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut config = None::<PathBuf>;
    let mut policy = None::<PathBuf>;
    let mut fail = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config = Some(args.next().ok_or("--config needs a path")?.into()),
            "--bundle" => {
                let d = PathBuf::from(args.next().ok_or("--bundle needs a directory")?);
                config = Some(d.join("config.json"));
            }
            "--policy" => policy = Some(args.next().ok_or("--policy needs a path")?.into()),
            "--fail-on-findings" => fail = true,
            "--help" | "-h" => {
                println!("oci-runtime-bundle-validator --config FILE | --bundle DIR [--policy FILE] [--fail-on-findings]");
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {a}")),
        }
    }
    let p = config.ok_or("provide --config FILE or --bundle DIR")?;
    let bytes = read_bounded(&p, MAX_CONFIG)?;
    let spec: Spec =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid OCI JSON: {e}"))?;
    let mut findings = validate(&spec);
    if let Some(pp) = policy {
        let pb = read_bounded(&pp, MAX_POLICY)?;
        let pol: Policy =
            serde_json::from_slice(&pb).map_err(|e| format!("invalid policy JSON: {e}"))?;
        for f in &mut findings {
            if !f.severity.eq(&Severity::Error) {
                if let Some(s) = pol.overrides.get(&f.id) {
                    f.severity = s.clone();
                }
            }
        }
    }
    findings.sort_by(|a, b| (&a.path, &a.id).cmp(&(&b.path, &b.id)));
    let valid = !findings.iter().any(|x| x.severity == Severity::Error);
    println!(
        "{}",
        serde_json::to_string(&Report { valid, findings }).map_err(|e| e.to_string())?
    );
    if fail && !valid {
        process::exit(2);
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("oci-runtime-bundle-validator: {e}");
        process::exit(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cross_field_capabilities_and_policy_scope() {
        let s:Spec=serde_json::from_str(r#"{"ociVersion":"1.0.2","process":{"args":["/bin/sh"],"noNewPrivileges":true,"capabilities":{"bounding":[],"effective":["CAP_SYS_ADMIN"]}},"root":{"path":"rootfs","readonly":true}}"#).unwrap();
        let f = validate(&s);
        assert!(f.iter().any(|x| x.id == "capability-outside-bounding"
            && x.path == "/process/capabilities/effective"));
        assert!(f.iter().any(|x| x.id == "sys-admin-capability"));
    }
    #[test]
    fn stable_mount_path_and_hazard_detection() {
        let s:Spec=serde_json::from_str(r#"{"ociVersion":"1.0.2","process":{"args":["x"],"user":{"uid":1,"gid":1},"noNewPrivileges":true},"root":{"path":"rootfs","readonly":true},"mounts":[{"destination":"/host","source":"/","options":["rw"]}]}"#).unwrap();
        let f = validate(&s);
        assert!(f
            .iter()
            .any(|x| x.id == "host-sensitive-mount" && x.path == "/mounts/0/source"));
        assert!(f
            .windows(2)
            .all(|w| (&w[0].path, &w[0].id) <= (&w[1].path, &w[1].id)));
    }
}
