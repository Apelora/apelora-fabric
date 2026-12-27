// SPDX-License-Identifier: AGPL-3.0-only
//! Persistent volumes of a module (docs/architecture/STORAGE.md).
//!
//! A design asks for a volume by name, size, class and mount path; it never names a pool. The
//! control plane resolves the class to a pool before the spec reaches the worker. Each instance
//! gets its own volumes, named after it, created on the member Incus placed the instance on
//! (Incus does not place an instance next to a member-local volume). Volumes outlive their
//! instance: removing a module never deletes its data.

use serde::{Deserialize, Serialize};

use crate::{InstanceKind, is_valid_name};

/// Volume config key naming the design's volume (`data`); the application and module keys
/// are the instance ones ([`crate::APPLICATION_KEY`], [`crate::MODULE_KEY`]).
pub const VOLUME_KEY: &str = "user.apelora.volume";
/// Label on a backup copy naming the volume it is a copy of.
pub const BACKUP_OF_KEY: &str = "user.apelora.backup-of";
/// Volumes one module may ask for.
pub const MAX_VOLUMES: usize = 4;
/// Smallest and largest volume Apelora creates, in MiB (64 MiB to 4 TiB).
pub const MIN_SIZE_MIB: u32 = 64;
pub const MAX_SIZE_MIB: u32 = 4 * 1024 * 1024;
/// Longest volume name in a design, so `<instance>-<volume>` stays a valid Incus name.
const MAX_NAME: usize = 16;

/// What the volume holds: a mounted filesystem or a raw disk (virtual machines only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum VolumeContent {
    #[default]
    Filesystem,
    Block,
}

impl VolumeContent {
    pub fn as_str(self) -> &'static str {
        match self {
            VolumeContent::Filesystem => "filesystem",
            VolumeContent::Block => "block",
        }
    }
}

/// The policy a volume is created under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum VolumeClass {
    /// Persistent, one writer, on the member's own pool; moving it means stopping the instance,
    /// and a failed member's data waits for the member or a restore.
    #[default]
    DataLocal,
    /// Persistent, one writer, on a shared pool every member reaches (clustered LVM on a SAN,
    /// distributed storage). The module's root disk goes there too, so after its member fails
    /// and is fenced it restarts on another member (ADR 0013).
    DataReplicated,
}

impl VolumeClass {
    pub fn as_str(self) -> &'static str {
        match self {
            VolumeClass::DataLocal => "data-local",
            VolumeClass::DataReplicated => "data-replicated",
        }
    }

    /// Whether volumes of this class live on a shared pool (created without a member).
    pub fn shared(self) -> bool {
        self == VolumeClass::DataReplicated
    }
}

/// Incus storage drivers whose pools every member reaches (Incus calls them remote): an
/// instance on them can start on another member without copying data.
pub const SHARED_DRIVERS: &[&str] = &["lvmcluster", "ceph"];

/// Whether a pool with this Incus driver is shared by all members.
pub fn is_shared_driver(driver: &str) -> bool {
    SHARED_DRIVERS.contains(&driver)
}

/// Checks that a module's volumes do not mix classes: a module restarts on another member only
/// when everything it stores is on the shared pool, so `data-local` and `data-replicated`
/// together would promise what cannot happen.
pub fn validate_classes(module: &str, volumes: &[VolumeMount]) -> Result<(), String> {
    let shared = volumes.iter().filter(|v| v.class.shared()).count();
    if shared > 0 && shared < volumes.len() {
        return Err(format!(
            "{module}: volumes of class data-replicated and data-local cannot be mixed (a data-local volume cannot follow the module to another server)"
        ));
    }
    Ok(())
}

/// Whether a module restarts on another member after its member fails: every volume (at least
/// one) is `data-replicated`.
pub fn restarts_elsewhere(volumes: &[VolumeMount]) -> bool {
    !volumes.is_empty() && volumes.iter().all(|v| v.class.shared())
}

/// A volume a module asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct VolumeMount {
    /// Name in the design, e.g. `data`: lowercase letters, digits and `-`, at most 16.
    pub name: String,
    /// The volume's size in MiB.
    pub size_mib: u32,
    /// `filesystem` (mounted at `path`; the default) or `block` (a raw disk, for virtual machines).
    #[serde(default)]
    pub content: VolumeContent,
    /// `data-local` (on its server's own disks; the default) or `data-replicated` (on the shared
    /// pool, so the module can restart on another server after a failure).
    #[serde(default)]
    pub class: VolumeClass,
    /// Where a filesystem volume is mounted inside the instance; none for a block volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The pool the class resolves to. Set by the control plane, never by a caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Who owns the new, empty volume inside the instance: a program that does not run as root
    /// needs its own user here to write to it. Used only when the volume is made; none is root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<VolumeOwner>,
}

/// The user and group a new volume belongs to, as numbers inside the instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VolumeOwner {
    /// The user's number, 0 to 65535.
    pub uid: u16,
    /// The group's number, 0 to 65535.
    pub gid: u16,
}

impl VolumeMount {
    /// Checks the volume on its own and for an instance of `kind`.
    pub fn validate(&self, kind: InstanceKind) -> Result<(), String> {
        let n = &self.name;
        if n.len() > MAX_NAME || !is_valid_name(n) || n.bytes().any(|c| c.is_ascii_uppercase()) {
            return Err(format!(
                "invalid volume name {n:?} (lowercase letters, digits and hyphens, at most {MAX_NAME})"
            ));
        }
        if !(MIN_SIZE_MIB..=MAX_SIZE_MIB).contains(&self.size_mib) {
            return Err(format!(
                "volume {n}: size must be {MIN_SIZE_MIB} MiB to {} GiB",
                MAX_SIZE_MIB / 1024
            ));
        }
        match (self.content, &self.path) {
            (VolumeContent::Filesystem, None) => {
                return Err(format!(
                    "volume {n}: a filesystem volume needs a mount path"
                ));
            }
            (VolumeContent::Filesystem, Some(p)) => {
                valid_mount_path(p).map_err(|why| format!("volume {n}: mount path {p:?} {why}"))?
            }
            (VolumeContent::Block, Some(_)) => {
                return Err(format!("volume {n}: a block volume has no mount path"));
            }
            (VolumeContent::Block, None) if kind != InstanceKind::VirtualMachine => {
                return Err(format!(
                    "volume {n}: block volumes attach only to virtual machines"
                ));
            }
            (VolumeContent::Block, None) => {}
        }
        if self.owner.is_some() && self.content != VolumeContent::Filesystem {
            return Err(format!("volume {n}: only a filesystem volume has an owner"));
        }
        if let Some(p) = &self.pool
            && !is_valid_name(p)
        {
            return Err(format!("volume {n}: invalid pool name {p:?}"));
        }
        Ok(())
    }

    /// The Incus disk device the volume is attached as.
    pub fn device(&self) -> String {
        format!("vol-{}", self.name)
    }
}

/// The Incus volume of `instance` for the design's volume `volume`.
pub fn volume_name(instance: &str, volume: &str) -> String {
    format!("{instance}-{volume}")
}

/// An absolute path without `.` or `..` segments, not `/` itself, of printable characters.
fn valid_mount_path(p: &str) -> Result<(), &'static str> {
    if !p.starts_with('/') || p == "/" {
        return Err("must be an absolute path below /");
    }
    if p.len() > 255 || p.chars().any(|c| c.is_control()) {
        return Err("is too long or has control characters");
    }
    if p.split('/').any(|s| s == "." || s == "..") {
        return Err("must not contain . or ..");
    }
    Ok(())
}

/// Checks a set of volumes for one instance: each on its own, names and paths unique, and the
/// Incus volume names valid for `instance`.
pub fn validate_volumes(
    instance: &str,
    kind: InstanceKind,
    volumes: &[VolumeMount],
) -> Result<(), String> {
    if volumes.len() > MAX_VOLUMES {
        return Err(format!("at most {MAX_VOLUMES} volumes per module"));
    }
    let mut names = std::collections::BTreeSet::new();
    let mut paths = std::collections::BTreeSet::new();
    for v in volumes {
        v.validate(kind)?;
        if !names.insert(v.name.as_str()) {
            return Err(format!("volume {} is listed twice", v.name));
        }
        if let Some(p) = &v.path
            && !paths.insert(p.trim_end_matches('/'))
        {
            return Err(format!("two volumes are mounted at {p}"));
        }
        let full = volume_name(instance, &v.name);
        if !is_valid_name(&full) {
            return Err(format!(
                "volume {}: {full:?} is too long for Incus; shorten the module or volume name",
                v.name
            ));
        }
    }
    validate_classes(instance, volumes)
}

/// Resize is grow-only: Incus accepts a shrink, which can destroy data.
pub fn check_resize(current_mib: u32, wanted_mib: u32) -> Result<(), String> {
    if wanted_mib < current_mib {
        return Err(format!(
            "volumes only grow: {wanted_mib} MiB is smaller than the current {current_mib} MiB"
        ));
    }
    if wanted_mib > MAX_SIZE_MIB {
        return Err(format!("at most {} GiB", MAX_SIZE_MIB / 1024));
    }
    Ok(())
}

/// How often something is done for a volume and how many results are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    /// Minutes between two runs: 15 minutes to one week.
    pub every_minutes: u32,
    /// How many of the scheduled results are kept: 1 to 50.
    pub keep: u32,
}

impl Schedule {
    pub fn validate(&self, what: &str) -> Result<(), String> {
        if !(15..=7 * 24 * 60).contains(&self.every_minutes) {
            return Err(format!("{what}: every 15 minutes to once a week"));
        }
        if !(1..=50).contains(&self.keep) {
            return Err(format!("{what}: keep 1 to 50"));
        }
        Ok(())
    }
}

/// Prefix of the snapshots the scheduler takes; only these are ever pruned by it.
pub const AUTO_SNAPSHOT_PREFIX: &str = "auto-";

/// `<prefix>YYYYMMDD-HHMMSS` for a moment in UTC.
pub fn stamped(prefix: &str, at: time::OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    format!(
        "{prefix}{:04}{:02}{:02}-{:02}{:02}{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// Which scheduled snapshots to delete so that the newest `keep` remain. Names sort by time;
/// snapshots someone took by hand are never pruned.
pub fn snapshots_to_prune<'a>(names: &[&'a str], keep: u32) -> Vec<&'a str> {
    let mut auto: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| n.starts_with(AUTO_SNAPSHOT_PREFIX))
        .collect();
    auto.sort_unstable();
    let excess = auto.len().saturating_sub(keep as usize);
    auto.truncate(excess);
    auto
}

/// The Incus name of a backup copy of `volume` taken at `at`: `<volume>-bk-<YYYYMMDDHHMMSS>`,
/// shortened from the front of the volume's name when needed so it stays a valid name.
pub fn backup_name(volume: &str, at: time::OffsetDateTime) -> String {
    let stamp = stamped("", at).replace('-', "");
    let suffix = format!("-bk-{stamp}");
    let room = 63 - suffix.len();
    let base: String = volume.chars().take(room).collect();
    format!("{}{suffix}", base.trim_end_matches('-'))
}

/// `<volume>-im-YYYYMMDDHHMMSS`: the backup copy an import makes from an export (ADR 0028),
/// shortened like [`backup_name`] to stay a valid Incus name.
pub fn imported_name(volume: &str, at: time::OffsetDateTime) -> String {
    let stamp = stamped("", at).replace('-', "");
    let suffix = format!("-im-{stamp}");
    let room = 63 - suffix.len();
    let base: String = volume.chars().take(room).collect();
    format!("{}{suffix}", base.trim_end_matches('-'))
}

/// The names an export uses (ADR 0028), all built from Incus names Apelora checked: never a
/// path someone typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportNames {
    /// `<application>/<volume>`, under the export directory.
    pub directory: String,
    /// `<backup>.<first 8 hex of the export id>.tar.gz.age`: the encrypted file.
    pub file: String,
    /// `apelora-export-<first 8 hex>`: the archive Incus writes on the member, deleted after.
    pub archive: String,
    /// The decrypted archive's name in the worker's import directory (`file` without `.age`).
    pub staged: String,
}

impl ExportNames {
    /// The encrypted file's path under the export directory.
    pub fn location(&self) -> String {
        format!("{}/{}", self.directory, self.file)
    }
}

/// The names of an export of `backup` of `volume`, whose id in hexadecimal is `id_hex` (the
/// first 8 digits are used); `None` unless all three names are valid Incus names (letters,
/// digits and `-`), so no name can climb out of the directory or hide a file.
pub fn export_names(
    application: &str,
    volume: &str,
    backup: &str,
    id_hex: &str,
) -> Option<ExportNames> {
    let short = id_hex.get(..8)?;
    if ![application, volume, backup]
        .iter()
        .all(|n| crate::is_valid_name(n))
        || !short.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let staged = format!("{backup}.{short}.tar.gz");
    Some(ExportNames {
        directory: format!("{application}/{volume}"),
        file: format!("{staged}.age"),
        archive: format!("apelora-export-{short}"),
        staged,
    })
}

/// The decrypted archive's name for an export recorded at `location`: its last part without
/// `.age`. `None` for anything [`export_names`] would not have made.
pub fn staged_name(location: &str) -> Option<String> {
    let mut parts = location.split('/');
    let (Some(app), Some(volume), Some(file), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let staged = file.strip_suffix(".age")?;
    let (backup, rest) = staged.split_once('.')?;
    let (short, ext) = rest.split_once('.')?;
    (crate::is_valid_name(app)
        && crate::is_valid_name(volume)
        && crate::is_valid_name(backup)
        && short.len() == 8
        && short.bytes().all(|c| c.is_ascii_hexdigit())
        && ext == "tar.gz")
        .then(|| staged.to_owned())
}

/// The server a volume was recorded on, as the cluster is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Server {
    /// Incus can read the volume (also on an evacuated member), or it belongs to no member.
    Reachable,
    /// In the cluster, but it does not answer; its status.
    Unreachable(String),
    /// Not in the cluster any more, and the volumes on its own pools with it.
    Gone,
}

/// Looks `member` up. Empty or `none` is a standalone server or a shared pool.
pub fn server_of(member: &str, members: &[crate::ClusterMember]) -> Server {
    if member.is_empty() || member == "none" {
        return Server::Reachable;
    }
    match members.iter().find(|m| m.name == member) {
        None => Server::Gone,
        Some(m) if m.status == "Online" || m.status == "Evacuated" => Server::Reachable,
        Some(m) => Server::Unreachable(m.status.clone()),
    }
}

/// The online member a copy goes to: the first by name that is not `apart_from`, so that one
/// failure never takes both, or `apart_from` when it is the only one. `None` on a standalone
/// server.
pub fn copy_member(apart_from: &str, members: &[crate::ClusterMember]) -> Option<String> {
    let mut online: Vec<&str> = members
        .iter()
        .filter(|m| m.status == "Online")
        .map(|m| m.name.as_str())
        .collect();
    online.sort_unstable();
    online
        .iter()
        .find(|m| **m != apart_from)
        .or_else(|| online.first())
        .map(|m| (*m).to_owned())
}

/// What restoring a volume from one of its backups would do (the dry run of a restore). The
/// restore copies the backup over the volume (an Incus `refresh` copy): everything written since
/// the backup is replaced and the volume's own snapshots are deleted, so a safety backup of the
/// current data is taken first unless the person says otherwise. A volume that is gone, with its
/// server or by itself, is made again from the backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RestorePlan {
    /// The volume to overwrite (Incus name): what to type to confirm.
    pub volume: String,
    /// The pool the volume is in.
    pub pool: String,
    /// Member of a member-local pool; empty on a standalone server. With `recreates`, the member
    /// the volume is made again on.
    pub member: String,
    /// The volume is not in Incus any more: the restore makes it again from the backup.
    #[serde(default)]
    pub recreates: bool,
    /// The volume's size in MiB.
    pub size_mib: u32,
    /// The backup's Incus name.
    pub backup: String,
    /// The pool the backup is in.
    pub backup_pool: String,
    /// The member that holds the backup, for a member-local pool.
    pub backup_member: String,
    /// When the backup was taken (RFC 3339): everything written after it is replaced.
    pub backup_taken_at: String,
    /// The volume's own snapshots, which the restore deletes.
    pub snapshots_deleted: Vec<String>,
    /// Instances using the volume.
    pub used_by: Vec<String>,
    /// Of those, the ones running now: they must be stopped first.
    pub running: Vec<String>,
    /// The pool a safety backup of the current data goes to; `None` when none is taken.
    pub safety_backup_pool: Option<String>,
    /// Why the restore cannot run now; empty when it can.
    pub blocked: Vec<String>,
    /// What the restore job will do, in order.
    pub steps: Vec<String>,
}

/// What is known about the volume a restore writes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VolumeNow<'a> {
    Present,
    /// Its server does not answer; the server's status. The volume may well be whole.
    Unreachable(&'a str),
    /// Gone, by itself or with its server: made again on this member (empty where the pool is
    /// shared or the server standalone).
    Lost(&'a str),
}

/// What [`plan_restore`] looks at.
#[derive(Debug, Clone)]
pub struct RestoreSubject<'a> {
    pub volume: &'a str,
    pub pool: &'a str,
    pub member: &'a str,
    pub size_mib: u32,
    /// Whether Incus has the volume.
    pub now: VolumeNow<'a>,
    pub backup: &'a str,
    pub backup_pool: &'a str,
    pub backup_member: &'a str,
    pub backup_taken_at: &'a str,
    /// The backup exists in Incus.
    pub backup_present: bool,
    pub snapshots: &'a [String],
    /// Instances using the volume, with whether each runs now.
    pub users: &'a [(String, bool)],
    /// Where a safety backup would go (the configured backup pool), if anywhere.
    pub safety_pool: Option<&'a str>,
    /// The person asked for a safety backup.
    pub safety_backup: bool,
}

/// The dry run of a restore: what is replaced, what blocks it and the steps. Pure.
pub fn plan_restore(s: &RestoreSubject<'_>) -> RestorePlan {
    let running: Vec<String> = s
        .users
        .iter()
        .filter(|(_, r)| *r)
        .map(|(n, _)| n.clone())
        .collect();
    let mut blocked = Vec::new();
    if let VolumeNow::Unreachable(status) = s.now {
        blocked.push(format!(
            "volume {} is on {}, which is {status}: wait for the server, or remove it from the cluster if it is lost for good; the volume is then made again on another server",
            s.volume, s.member
        ));
    }
    if !s.backup_present {
        blocked.push(format!("backup {} is not in Incus", s.backup));
    }
    if !running.is_empty() {
        blocked.push(format!(
            "shut down the application first: {} is running, and a volume is never overwritten under a running instance",
            running.join(", ")
        ));
    }
    let lost = match s.now {
        VolumeNow::Lost(on) => Some(on),
        _ => None,
    };
    // Of a volume that is gone there is nothing to keep.
    let safety = if s.safety_backup && lost.is_none() {
        match s.safety_pool {
            Some(p) => Some(p.to_owned()),
            None => {
                blocked.push(
                    "no backup pool is configured (APELORA_BACKUP_POOL) for the safety backup"
                        .into(),
                );
                None
            }
        }
    } else {
        None
    };
    let member = lost.unwrap_or(s.member);
    let at = if member.is_empty() {
        String::new()
    } else {
        format!(" on {member}")
    };
    let mut steps = Vec::new();
    if let Some(p) = &safety {
        steps.push(format!(
            "Copy the volume as it is now into pool {p} (a safety backup, listed with the others)"
        ));
    }
    if lost.is_some() {
        steps.push(format!(
            "Make volume {} again{at}, from backup {}",
            s.volume, s.backup
        ));
        if s.users.is_empty() {
            steps.push(format!(
                "Then deploy the application again: the module is created{at} with this data"
            ));
        }
    } else {
        steps.push(format!(
            "Copy backup {} over volume {}{at}",
            s.backup, s.volume
        ));
    }
    if !s.snapshots.is_empty() {
        steps.push(format!(
            "Incus deletes the volume's {} snapshot{} while copying",
            s.snapshots.len(),
            if s.snapshots.len() == 1 { "" } else { "s" }
        ));
    }
    if !s.users.is_empty() {
        steps.push(format!(
            "Leave {} stopped: start {} again once the data is checked",
            s.users
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            if s.users.len() == 1 { "it" } else { "them" }
        ));
    }
    RestorePlan {
        volume: s.volume.to_owned(),
        pool: s.pool.to_owned(),
        member: member.to_owned(),
        recreates: lost.is_some(),
        size_mib: s.size_mib,
        backup: s.backup.to_owned(),
        backup_pool: s.backup_pool.to_owned(),
        backup_member: s.backup_member.to_owned(),
        backup_taken_at: s.backup_taken_at.to_owned(),
        snapshots_deleted: s.snapshots.to_vec(),
        used_by: s.users.iter().map(|(n, _)| n.clone()).collect(),
        running,
        safety_backup_pool: safety,
        blocked,
        steps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject<'a>(users: &'a [(String, bool)], snapshots: &'a [String]) -> RestoreSubject<'a> {
        RestoreSubject {
            volume: "shop-db-01-data",
            pool: "local",
            member: "m1",
            size_mib: 1024,
            now: VolumeNow::Present,
            backup: "shop-db-01-data-bk-20261021120000",
            backup_pool: "backup",
            backup_member: "m2",
            backup_taken_at: "2026-10-21T12:00:00Z",
            backup_present: true,
            snapshots,
            users,
            safety_pool: Some("backup"),
            safety_backup: true,
        }
    }

    #[test]
    fn data_replicated_volumes_are_shared_and_cannot_be_mixed_with_local_ones() {
        let mut a = fs("data", "/data");
        a.class = VolumeClass::DataReplicated;
        let mut b = fs("logs", "/logs");
        assert!(restarts_elsewhere(std::slice::from_ref(&a)));
        assert!(!restarts_elsewhere(&[]), "nothing on the shared pool");
        assert!(!restarts_elsewhere(std::slice::from_ref(&b)));
        let mixed = validate_volumes(
            "shop-db-01",
            InstanceKind::Container,
            &[a.clone(), b.clone()],
        )
        .expect_err("mixed");
        assert!(mixed.contains("cannot be mixed"), "{mixed}");
        b.class = VolumeClass::DataReplicated;
        assert!(validate_volumes("shop-db-01", InstanceKind::Container, &[a, b.clone()]).is_ok());
        assert!(restarts_elsewhere(&[b]));
        assert!(is_shared_driver("lvmcluster") && is_shared_driver("ceph"));
        assert!(!is_shared_driver("btrfs") && !is_shared_driver("lvm"));
        assert_eq!(
            serde_json::to_value(VolumeClass::DataReplicated).expect("json"),
            serde_json::json!("data-replicated")
        );
    }

    #[test]
    fn a_restore_says_what_it_replaces_and_refuses_under_a_running_instance() {
        let snaps = vec!["snap-1".to_owned(), "auto-2".to_owned()];
        let stopped = vec![("shop-db-01".to_owned(), false)];
        let p = plan_restore(&subject(&stopped, &snaps));
        assert!(p.blocked.is_empty(), "{:?}", p.blocked);
        assert_eq!(p.safety_backup_pool.as_deref(), Some("backup"));
        assert_eq!(p.snapshots_deleted, snaps);
        assert_eq!(p.steps.len(), 4, "{:?}", p.steps);
        assert!(p.steps[0].contains("safety backup"));
        assert!(p.steps[2].contains("2 snapshots"));

        let running = vec![("shop-db-01".to_owned(), true)];
        let p = plan_restore(&subject(&running, &[]));
        assert_eq!(p.running, vec!["shop-db-01".to_owned()]);
        assert!(p.blocked[0].starts_with("shut down the application first: shop-db-01 is running"));

        let mut s = subject(&stopped, &[]);
        s.safety_pool = None;
        assert!(plan_restore(&s).blocked[0].contains("APELORA_BACKUP_POOL"));
        s.safety_backup = false;
        let p = plan_restore(&s);
        assert!(p.blocked.is_empty() && p.safety_backup_pool.is_none());
        assert!(p.steps[0].starts_with("Copy backup"));

        let mut s = subject(&stopped, &[]);
        s.now = VolumeNow::Unreachable("Offline");
        s.backup_present = false;
        let p = plan_restore(&s);
        assert_eq!(p.blocked.len(), 2);
        assert!(p.blocked[0].contains("on m1, which is Offline"));
        assert!(!p.recreates, "it may come back with its server");
    }

    #[test]
    fn a_lost_volume_is_made_again_from_the_backup_with_nothing_to_keep() {
        let mut s = subject(&[], &[]);
        s.now = VolumeNow::Lost("m3");
        s.safety_pool = None;
        let p = plan_restore(&s);
        assert!(p.blocked.is_empty(), "{:?}", p.blocked);
        assert_eq!((p.recreates, p.member.as_str()), (true, "m3"));
        assert!(p.safety_backup_pool.is_none(), "nothing to back up");
        assert_eq!(p.steps.len(), 2, "{:?}", p.steps);
        assert!(p.steps[0].starts_with("Make volume shop-db-01-data again on m3"));
        assert!(p.steps[1].starts_with("Then deploy the application again"));
        s.backup_present = false;
        assert_eq!(plan_restore(&s).blocked.len(), 1, "no backup, no volume");
    }

    #[test]
    fn a_server_is_looked_up_and_a_copy_goes_to_another_one() {
        let m = |name: &str, status: &str| crate::ClusterMember {
            name: name.into(),
            url: String::new(),
            roles: Vec::new(),
            status: status.into(),
            message: String::new(),
            architecture: "x86_64".into(),
            failure_domain: "default".into(),
            database: false,
            groups: Vec::new(),
            scheduler: "all".into(),
        };
        let all = [m("m3", "Online"), m("m2", "Offline"), m("m1", "Evacuated")];
        for (member, server) in [
            ("", Server::Reachable),
            ("none", Server::Reachable),
            ("m3", Server::Reachable),
            ("m1", Server::Reachable),
            ("m2", Server::Unreachable("Offline".into())),
            ("m9", Server::Gone),
        ] {
            assert_eq!(server_of(member, &all), server, "{member}");
        }
        assert_eq!(
            copy_member("m3", &all).as_deref(),
            Some("m3"),
            "the only one"
        );
        let all = [m("m3", "Online"), m("m1", "Online")];
        assert_eq!(copy_member("m1", &all).as_deref(), Some("m3"));
        assert_eq!(copy_member("m9", &all).as_deref(), Some("m1"));
        assert_eq!(copy_member("", &[]), None);
    }

    fn fs(name: &str, path: &str) -> VolumeMount {
        VolumeMount {
            name: name.into(),
            size_mib: 1024,
            content: VolumeContent::Filesystem,
            class: VolumeClass::DataLocal,
            path: Some(path.into()),
            pool: None,
            owner: None,
        }
    }

    #[test]
    fn a_filesystem_volume_needs_a_safe_absolute_path() {
        let ok = fs("data", "/var/lib/postgresql");
        assert_eq!(ok.validate(InstanceKind::Container), Ok(()));
        for bad in ["relative", "/", "/srv/../etc", "/srv/./x", "/a\nb"] {
            assert!(
                fs("data", bad).validate(InstanceKind::Container).is_err(),
                "{bad:?} accepted"
            );
        }
        let none = VolumeMount {
            path: None,
            ..ok.clone()
        };
        assert!(none.validate(InstanceKind::Container).is_err());
    }

    #[test]
    fn names_are_short_lowercase_and_sizes_bounded() {
        for bad in ["Data", "-x", "x-", "a_b", "abcdefghijklmnopq", ""] {
            assert!(
                fs(bad, "/srv").validate(InstanceKind::Container).is_err(),
                "{bad:?} accepted"
            );
        }
        assert!(
            fs("abcdefghijklmnop", "/srv")
                .validate(InstanceKind::Container)
                .is_ok()
        );
        for (size, ok) in [
            (63, false),
            (64, true),
            (MAX_SIZE_MIB, true),
            (MAX_SIZE_MIB + 1, false),
        ] {
            let v = VolumeMount {
                size_mib: size,
                ..fs("data", "/srv")
            };
            assert_eq!(v.validate(InstanceKind::Container).is_ok(), ok, "{size}");
        }
    }

    #[test]
    fn block_volumes_are_for_virtual_machines_and_have_no_path() {
        let block = VolumeMount {
            content: VolumeContent::Block,
            path: None,
            ..fs("disk", "/x")
        };
        assert!(block.validate(InstanceKind::VirtualMachine).is_ok());
        assert!(block.validate(InstanceKind::Container).is_err());
        let with_path = VolumeMount {
            path: Some("/srv".into()),
            ..block
        };
        assert!(with_path.validate(InstanceKind::VirtualMachine).is_err());
    }

    #[test]
    fn a_set_has_unique_names_and_paths_and_fits_incus_names() {
        let k = InstanceKind::Container;
        assert!(validate_volumes("shop-db-01", k, &[fs("data", "/a"), fs("logs", "/b")]).is_ok());
        assert!(validate_volumes("shop-db-01", k, &[fs("data", "/a"), fs("data", "/b")]).is_err());
        assert!(validate_volumes("shop-db-01", k, &[fs("data", "/a"), fs("logs", "/a/")]).is_err());
        let five: Vec<_> = (0..5)
            .map(|i| fs(&format!("v{i}"), &format!("/v{i}")))
            .collect();
        assert!(validate_volumes("shop-db-01", k, &five).is_err());
        let long = "a".repeat(59);
        assert!(validate_volumes(&long, k, &[fs("data", "/a")]).is_err());
    }

    #[test]
    fn resize_only_grows() {
        assert!(check_resize(1024, 1024).is_ok());
        assert!(check_resize(1024, 2048).is_ok());
        assert!(check_resize(1024, 512).is_err());
        assert!(check_resize(1024, MAX_SIZE_MIB + 1).is_err());
    }

    #[test]
    fn names_of_the_incus_volume_and_device() {
        assert_eq!(volume_name("shop-db-01", "data"), "shop-db-01-data");
        assert_eq!(fs("data", "/srv").device(), "vol-data");
    }

    #[test]
    fn schedules_are_bounded() {
        let ok = Schedule {
            every_minutes: 60,
            keep: 7,
        };
        assert!(ok.validate("snapshots").is_ok());
        for (every, keep) in [(14, 7), (7 * 24 * 60 + 1, 7), (60, 0), (60, 51)] {
            assert!(
                Schedule {
                    every_minutes: every,
                    keep
                }
                .validate("snapshots")
                .is_err(),
                "{every}/{keep}"
            );
        }
    }

    #[test]
    fn only_the_oldest_scheduled_snapshots_are_pruned() {
        let names = [
            "auto-20261021-010000",
            "manual-before-upgrade",
            "auto-20261021-030000",
            "auto-20261021-020000",
            "snap-20261020-120000",
        ];
        assert_eq!(snapshots_to_prune(&names, 2), vec!["auto-20261021-010000"]);
        assert_eq!(snapshots_to_prune(&names, 3), Vec::<&str>::new());
        assert_eq!(
            snapshots_to_prune(&names, 1),
            vec!["auto-20261021-010000", "auto-20261021-020000"]
        );
    }

    #[test]
    fn names_carry_the_time_and_stay_valid() {
        let at = time::macros::datetime!(2026-10-21 09:05:03 UTC);
        assert_eq!(stamped(AUTO_SNAPSHOT_PREFIX, at), "auto-20261021-090503");
        assert_eq!(
            backup_name("shop-db-01-data", at),
            "shop-db-01-data-bk-20261021090503"
        );
        let long = format!("{}-data", "a".repeat(55));
        let b = backup_name(&long, at);
        assert!(crate::is_valid_name(&b) && b.len() <= 63, "{b}");
        assert!(b.ends_with("-bk-20261021090503"));
        assert_eq!(
            imported_name("shop-db-01-data", at),
            "shop-db-01-data-im-20261021090503"
        );
        let i = imported_name(&long, at);
        assert!(crate::is_valid_name(&i) && i.len() <= 63, "{i}");
    }

    #[test]
    fn export_names_are_plain_relative_paths_built_from_checked_names() {
        let id = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        let n = export_names(
            "shop",
            "shop-db-01-data",
            "shop-db-01-data-bk-20261021090503",
            id,
        )
        .expect("names");
        assert_eq!(n.directory, "shop/shop-db-01-data");
        assert_eq!(
            n.file,
            "shop-db-01-data-bk-20261021090503.0f1e2d3c.tar.gz.age"
        );
        assert_eq!(
            n.location(),
            "shop/shop-db-01-data/shop-db-01-data-bk-20261021090503.0f1e2d3c.tar.gz.age"
        );
        assert_eq!(n.archive, "apelora-export-0f1e2d3c");
        assert_eq!(
            n.staged,
            "shop-db-01-data-bk-20261021090503.0f1e2d3c.tar.gz"
        );
        assert_eq!(
            staged_name(&n.location()).as_deref(),
            Some(n.staged.as_str())
        );
        // Nothing that could leave the directory, hide a file or name another one.
        for (app, volume, backup) in [
            ("..", "v", "b"),
            ("shop", "../etc", "b"),
            ("shop", "v", "b/../../x"),
            ("shop", "v", ".hidden"),
            ("", "v", "b"),
            ("shop", "v", "b c"),
        ] {
            assert!(
                export_names(app, volume, backup, id).is_none(),
                "{app} {volume} {backup}"
            );
        }
        assert!(
            export_names("shop", "v", "b", "0f1e").is_none(),
            "a short id"
        );
        assert!(
            export_names("shop", "v", "b", "../../xyz").is_none(),
            "an id that is not hex"
        );
        assert_eq!(staged_name("shop/v/b.12345678.tar.gz"), None);
        assert_eq!(staged_name("../b.tar.gz.age"), None);
    }
}
