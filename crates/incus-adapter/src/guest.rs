// SPDX-License-Identifier: AGPL-3.0-only
//! Work done inside a running instance by its own programs (ADR 0039): installing packages with
//! its package manager, and copying one file in or out as the user a terminal session has.
//!
//! Both go through exec, never through Incus's file API, which writes as root of the instance: a
//! copy can touch exactly what the same person's terminal could. Every program is started from an
//! argument list. The copy's two scripts are fixed text that gets the path as an argument.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use apelora_domain::is_valid_name;
use apelora_domain::packages::{is_valid_package, label};
use tokio::sync::{mpsc, oneshot};

use crate::client::IncusClient;
use crate::shell::{GuestRun, RunEnded, keep_last};
use crate::{AdapterError, MockIncus, Provider, ShellRequest};

/// Longest path a copy takes, in bytes.
pub const MAX_PATH: usize = 1024;
/// How long a copy may stand still before it is given up.
const COPY_STALL: Duration = Duration::from_secs(30);
/// How long a program may leave its input or output untouched while it installs packages. Nothing
/// is sent and all output is read, so this only guards against a broken connection.
const INSTALL_STALL: Duration = Duration::from_secs(60);
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

// ---- packages ---------------------------------------------------------------------------------

/// A package manager Apelora uses, recognised by the program the guest has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Manager {
    Apt,
    Dnf,
    Apk,
    Zypper,
}

impl Manager {
    const ALL: [Manager; 4] = [Manager::Apt, Manager::Dnf, Manager::Apk, Manager::Zypper];

    fn program(self) -> &'static str {
        match self {
            Manager::Apt => "apt-get",
            Manager::Dnf => "dnf",
            Manager::Apk => "apk",
            Manager::Zypper => "zypper",
        }
    }

    /// The programs that install `packages`, in order. Each may be repeated: a package that is
    /// there already is left as it is. None removes a package or replaces a changed
    /// configuration file.
    fn commands(self, packages: &[String]) -> Vec<Vec<String>> {
        let line = |fixed: &[&str], names: &[String]| -> Vec<String> {
            fixed
                .iter()
                .map(|a| (*a).to_owned())
                .chain(names.iter().cloned())
                .collect()
        };
        match self {
            Manager::Apt => vec![
                // Finishes what an interrupted installation left half done; otherwise nothing.
                line(&["dpkg", "--force-confold", "--configure", "-a"], &[]),
                // Without this option, an update that reached no server counts as a success.
                line(
                    &[
                        "apt-get",
                        "-q",
                        "-o",
                        "APT::Update::Error-Mode=any",
                        "update",
                    ],
                    &[],
                ),
                line(
                    &[
                        "apt-get",
                        "-q",
                        "-y",
                        "--no-remove",
                        "-o",
                        "DPkg::Lock::Timeout=120",
                        "-o",
                        "Dpkg::Options::=--force-confold",
                        // Without this option, a name with a dot that no package has is a
                        // pattern: `lib.` would install every package it matches.
                        "-o",
                        "APT::Cmd::Pattern-Only=true",
                        "install",
                    ],
                    packages,
                ),
            ],
            Manager::Dnf => vec![line(&["dnf", "-y", "install"], packages)],
            Manager::Apk => vec![line(
                &["apk", "--wait", "120", "--no-cache", "add"],
                packages,
            )],
            Manager::Zypper => vec![line(&["zypper", "--non-interactive", "install"], packages)],
        }
    }

    /// Whether `exit` means that the packages are installed. zypper also says with it that the
    /// system (102) or zypper itself (103) should be restarted.
    fn installed(self, exit: i32) -> bool {
        exit == 0 || (self == Manager::Zypper && matches!(exit, 102 | 103))
    }

    /// Whether the manager failed because it knows no package of a name, having read its
    /// package lists. apk does not say whether it could: it then also warns.
    fn no_such_package(self, exit: i32, errors: &[u8]) -> bool {
        let e = String::from_utf8_lossy(errors);
        match self {
            Manager::Apt => {
                e.contains("Unable to locate package") || e.contains("Couldn't find any package")
            }
            Manager::Dnf => {
                e.contains("Unable to find a match") || e.contains("No match for argument")
            }
            Manager::Apk => e.contains("(no such package)") && !e.contains("WARNING"),
            Manager::Zypper => exit == 104,
        }
    }
}

/// Why packages were not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageFailure {
    /// Trying again does not help: the guest has no package manager Apelora knows, or the
    /// package manager knows no package of that name.
    Final(String),
    /// The guest did not answer, or its package manager failed: its last lines.
    Failed(String),
}

/// The last lines of what a package manager wrote, for people: standard output, then standard
/// error, without control characters and without a sign-in in a URL.
fn last_lines(output: &[u8], errors: &[u8]) -> String {
    let lines = |bytes: &[u8], most: usize| -> Vec<String> {
        let text = String::from_utf8_lossy(bytes);
        let mut last: Vec<String> = text
            .split(['\n', '\r'])
            .rev()
            .map(plain)
            .filter(|l| !l.is_empty())
            .take(most)
            .collect();
        last.reverse();
        last
    };
    let errors = lines(errors, 6);
    // Most managers explain themselves on standard error, some only on standard output.
    let mut all = lines(output, if errors.is_empty() { 6 } else { 2 });
    all.extend(errors);
    let text = all.join(" | ");
    let skip = text.chars().count().saturating_sub(1200);
    text.chars().skip(skip).collect()
}

/// One line without colours, control characters and URL sign-ins.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // An escape sequence ends with its first letter.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out.split(' ')
        .map(|word| match word.split_once("://") {
            Some((scheme, rest)) => match rest.split('/').next().and_then(|h| h.rfind('@')) {
                Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
                None => word.to_owned(),
            },
            None => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned()
}

/// Incus says that a guest has no such program with this error.
fn no_such_program(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("command not found") || e.contains("not executable")
}

impl IncusClient {
    /// The guest's package manager. A guest that has just started may not answer yet (a virtual
    /// machine's agent takes a while), so it is asked again until `until`.
    async fn package_manager(
        &self,
        project: &str,
        name: &str,
        until: Instant,
    ) -> Result<Result<Manager, PackageFailure>, AdapterError> {
        loop {
            let mut silent = None;
            for m in Manager::ALL {
                let command = [m.program().to_owned(), "--version".to_owned()];
                match self.run_probe(project, name, &command, 0, 15).await {
                    Ok(run) if run.exit == Some(0) => return Ok(Ok(m)),
                    Ok(run) if run.exit.is_some() => {}
                    Ok(run) => match run.error {
                        Some(e) if no_such_program(&e) => {}
                        Some(e) => silent = Some(e),
                        None => silent = Some("it did not answer in time".into()),
                    },
                    // Incus answered, but the guest cannot run anything yet.
                    Err(AdapterError::Api { status, message }) if status != 409 => {
                        silent = Some(message);
                    }
                    Err(e) => return Err(e),
                }
                if silent.is_some() {
                    break;
                }
            }
            let Some(why) = silent else {
                return Ok(Err(PackageFailure::Final(
                    "the instance has no package manager Apelora knows (apt-get, dnf, apk or zypper)"
                        .into(),
                )));
            };
            if Instant::now() >= until {
                return Ok(Err(PackageFailure::Failed(format!(
                    "the instance runs, but no program can be started in it yet: {}",
                    plain(&why)
                ))));
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn install_packages(
        &self,
        project: &str,
        name: &str,
        packages: &[String],
        answer: Duration,
        budget: Duration,
    ) -> Result<Result<(), PackageFailure>, AdapterError> {
        let manager = match self
            .package_manager(project, name, Instant::now() + answer)
            .await?
        {
            Ok(m) => m,
            Err(why) => return Ok(Err(why)),
        };
        let until = tokio::time::Instant::now() + budget;
        for command in manager.commands(packages) {
            let what = command[0].clone();
            let run = self
                .run_program(
                    &ShellRequest {
                        project: project.to_owned(),
                        name: name.to_owned(),
                        command,
                        uid: Some(0),
                        gid: Some(0),
                        cwd: Some("/".into()),
                        env: [
                            ("PATH", PATH),
                            ("HOME", "/root"),
                            ("LC_ALL", "C"),
                            ("DEBIAN_FRONTEND", "noninteractive"),
                            ("ZYPP_LOCK_TIMEOUT", "120"),
                        ]
                        .into_iter()
                        .map(|(k, v)| (k.to_owned(), v.to_owned()))
                        .collect(),
                        cols: 0,
                        rows: 0,
                        interactive: false,
                    },
                    INSTALL_STALL,
                )
                .await?;
            let GuestRun {
                input,
                mut output,
                ended,
            } = run;
            drop(input);
            let mut said = Vec::new();
            let read = async {
                while let Some(b) = output.recv().await {
                    keep_last(&mut said, &b, 4 * 1024);
                }
            };
            if tokio::time::timeout_at(until, read).await.is_err() {
                // Dropping `output` stops the program.
                return Ok(Err(PackageFailure::Failed(format!(
                    "{what} was stopped: installing packages took longer than {} minutes; its last lines: {}",
                    budget.as_secs() / 60,
                    last_lines(&said, &[])
                ))));
            }
            let RunEnded { exit, errors } = ended.await.map_err(|_| lost())?;
            match exit {
                Ok(exit) if manager.installed(exit) => {}
                Ok(exit) => {
                    let why = format!(
                        "{what} ended with status {exit}: {}",
                        last_lines(&said, &errors)
                    );
                    return Ok(Err(if manager.no_such_package(exit, &errors) {
                        PackageFailure::Final(why)
                    } else {
                        PackageFailure::Failed(why)
                    }));
                }
                Err(AdapterError::Api { message, .. }) => {
                    return Ok(Err(PackageFailure::Failed(format!(
                        "{what}: {}",
                        plain(&message)
                    ))));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Ok(()))
    }
}

fn lost() -> AdapterError {
    AdapterError::Connectivity("the program's result was lost".into())
}

// ---- files ------------------------------------------------------------------------------------

/// A file in a running instance, and the user that reads or writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestFile {
    pub project: String,
    pub name: String,
    /// The shell the guest has (one of the terminal's programs).
    pub shell: String,
    pub uid: u32,
    pub gid: u32,
    /// Absolute path of the file.
    pub path: String,
}

/// Why a file was not copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRefusal {
    /// No such file, or the user may not look into the folder.
    NotFound,
    /// A folder, a device or another thing that is not a regular file.
    NotAFile,
    /// The folder the file would be written to does not exist.
    NoFolder,
    /// The user may not read the file, or may not write in the folder.
    Denied,
    /// There is a file already, and it was not to be replaced.
    Exists,
    /// Its size in bytes, over the limit.
    TooLarge(u64),
    /// The bytes that arrived were not the bytes announced.
    Incomplete,
    /// Something else, in the program's words.
    Failed(String),
}

/// A file being read from a guest. Dropping it stops the copy.
#[derive(Debug)]
pub struct GuestDownload {
    /// Its size when the copy began. Exactly this many bytes are the file.
    pub size: u64,
    first: Vec<u8>,
    output: mpsc::Receiver<Vec<u8>>,
}

impl GuestDownload {
    /// The next bytes; `None` when the program sends no more.
    pub async fn chunk(&mut self) -> Option<Vec<u8>> {
        if !self.first.is_empty() {
            return Some(std::mem::take(&mut self.first));
        }
        self.output.recv().await
    }
}

/// A file being written into a guest. Dropping it before [`GuestUpload::finish`] stops the copy.
#[derive(Debug)]
pub struct GuestUpload {
    input: Option<mpsc::Sender<Vec<u8>>>,
    output: mpsc::Receiver<Vec<u8>>,
    ended: oneshot::Receiver<Result<(), FileRefusal>>,
}

impl GuestUpload {
    /// Hands over the next bytes; false when the guest takes no more ([`Self::finish`] says why).
    pub async fn send(&mut self, bytes: Vec<u8>) -> bool {
        match &self.input {
            Some(input) => input.send(bytes).await.is_ok(),
            None => false,
        }
    }

    /// Ends the input and waits until the file is in place, or left as it was.
    pub async fn finish(mut self) -> Result<(), FileRefusal> {
        self.input = None;
        while self.output.recv().await.is_some() {}
        self.ended
            .await
            .unwrap_or_else(|_| Err(FileRefusal::Failed("the copy's result was lost".into())))
    }
}

/// Exit statuses of the two scripts below.
const EXIT_NOT_FOUND: i32 = 20;
const EXIT_NOT_A_FILE: i32 = 21;
const EXIT_NO_FOLDER: i32 = 22;
const EXIT_DENIED: i32 = 23;
const EXIT_EXISTS: i32 = 24;
const EXIT_INCOMPLETE: i32 = 25;

/// Writes the size of file `$1` and a line feed, then the file. `$2`: the most bytes it may have.
const READ_FILE: &str = r#"[ -d "$1" ] && exit 21
[ -e "$1" ] || exit 20
[ -f "$1" ] || exit 21
[ -r "$1" ] || exit 23
s=$(stat -L -c %s "$1" 2>/dev/null) || s=$(wc -c < "$1") || exit 1
echo $((s))
[ "$s" -le "$2" ] || exit 0
exec cat "$1""#;

/// Writes standard input to file `$1`: under another name first, renamed when all `$2` bytes are
/// there, so a copy that breaks off leaves the file as it was. `$3`: `replace` or `new`. `$4`:
/// makes the other name, which `-C` never lets an existing file or link take. `$5`: the user it
/// runs as. Until the rename only that user can read it; a replaced file keeps its permissions,
/// and its owner when root copies, and a new one gets 0644.
///
/// Whoever may write to the folder can put a link in the place of any name in it, at any moment.
/// So the folder is entered once, and the new file is only touched through its open descriptor:
/// by name, root would hand its owner and permissions to the file a link leads to.
/// What is at `$1` is looked at again at the end, because an upload takes a while: `ln` never
/// takes the name of something that is there, and `mv -T` never moves into a folder.
const WRITE_FILE: &str = r#"[ -d "$1" ] && exit 21
[ -d "${1%/*}/" ] || exit 22
cd -P "${1%/*}/" 2>/dev/null || exit 23
f=./${1##*/}
{ [ -w . ] && [ -x . ]; } || exit 23
if [ -e "$f" ] || [ -L "$f" ]; then
[ "$3" = replace ] || exit 24
[ -f "$f" ] || exit 21
[ -w "$f" ] || exit 23
fi
t=./.apelora-copy-$4
umask 077
trap 'exit 23' EXIT
set -C
exec 3> "$t" || exit 23
set +C
trap 'rm -f "$t"' EXIT
trap 'exit 25' HUP INT TERM
p=/proc/self/fd/3
if ! [ -e "$p" ]; then
[ "$5" -ne 0 ] || { echo "/proc is not there" >&2; exit 1; }
p=$t
fi
[ -f "$p" ] || exit 23
cat >&3 || exit 1
n=$(wc -c < "$p") || exit 1
[ "$n" -eq "$2" ] || exit 25
m=644
if [ -e "$f" ]; then
if [ "$5" -eq 0 ]; then
o=$(stat -L -c %u:%g "$f") && chown "$o" "$p" || exit 1
fi
m=$(stat -L -c %a "$f" 2>/dev/null) || { m=600; if [ -x "$f" ]; then m=755; fi; }
fi
chmod "$(printf %o $((0$m & 0777)))" "$p" || exit 1
[ -d "$f" ] && exit 21
if [ "$3" != replace ]; then
ln "$t" "$f" 2>/dev/null && exit 0
if [ -e "$f" ] || [ -L "$f" ]; then exit 24; fi
fi
e=$(mv -fT "$t" "$f" 2>&1) && exit 0
[ -d "$f" ] && exit 21
[ "$5" -ne 0 ] || { echo "$e" >&2; exit 1; }
mv -f "$t" "$f""#;

/// Whether `path` may be asked for: absolute, naming something, and without control characters.
pub fn valid_path(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.starts_with('/')
        && !path.ends_with('/')
        && !path.chars().any(char::is_control)
}

fn refusal(exit: Result<i32, AdapterError>, errors: &[u8]) -> Result<(), FileRefusal> {
    Err(match exit {
        Ok(0) => return Ok(()),
        Ok(EXIT_NOT_FOUND) => FileRefusal::NotFound,
        Ok(EXIT_NOT_A_FILE) => FileRefusal::NotAFile,
        Ok(EXIT_NO_FOLDER) => FileRefusal::NoFolder,
        Ok(EXIT_DENIED) => FileRefusal::Denied,
        Ok(EXIT_EXISTS) => FileRefusal::Exists,
        Ok(EXIT_INCOMPLETE) => FileRefusal::Incomplete,
        Ok(other) => {
            let said = last_lines(&[], errors);
            FileRefusal::Failed(if said.is_empty() {
                format!("the copy ended with status {other}")
            } else {
                said
            })
        }
        Err(e) => FileRefusal::Failed(e.to_string()),
    })
}

impl GuestFile {
    fn check(&self) -> Result<(), AdapterError> {
        if !is_valid_name(&self.project) || !is_valid_name(&self.name) {
            return Err(AdapterError::InvalidConfig(
                "invalid project or instance name".into(),
            ));
        }
        if !self.shell.starts_with('/') {
            return Err(AdapterError::InvalidConfig("a copy needs a shell".into()));
        }
        if !valid_path(&self.path) {
            return Err(AdapterError::InvalidConfig(
                "a file's path is absolute, at most 1024 bytes long and without control characters"
                    .into(),
            ));
        }
        Ok(())
    }

    /// A fixed script, with the path and `more` as its arguments.
    fn request(&self, script: &str, more: &[String]) -> ShellRequest {
        ShellRequest {
            project: self.project.clone(),
            name: self.name.clone(),
            command: [&self.shell, "-c", script, "apelora-copy", &self.path]
                .into_iter()
                .map(str::to_owned)
                .chain(more.iter().cloned())
                .collect(),
            uid: Some(self.uid),
            gid: Some(self.gid),
            cwd: Some("/".into()),
            env: [("PATH", PATH), ("LC_ALL", "C")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect::<BTreeMap<_, _>>(),
            cols: 0,
            rows: 0,
            interactive: false,
        }
    }
}

impl IncusClient {
    async fn read_guest_file(
        &self,
        file: &GuestFile,
        max: u64,
    ) -> Result<Result<GuestDownload, FileRefusal>, AdapterError> {
        let GuestRun {
            input,
            mut output,
            ended,
        } = self
            .run_program(&file.request(READ_FILE, &[max.to_string()]), COPY_STALL)
            .await?;
        drop(input);
        // The first line is the size.
        let mut head = Vec::new();
        let line = tokio::time::timeout(COPY_STALL, async {
            while let Some(b) = output.recv().await {
                head.extend_from_slice(&b);
                if let Some(at) = head.iter().position(|b| *b == b'\n') {
                    return Some(at);
                }
                if head.len() > 64 {
                    return None;
                }
            }
            None
        })
        .await
        .map_err(|_| AdapterError::Connectivity("the instance did not answer in time".into()))?;
        let Some(at) = line else {
            drop(output);
            let end = ended.await.map_err(|_| lost())?;
            return Ok(Err(refusal(end.exit, &end.errors).err().unwrap_or_else(
                || FileRefusal::Failed("the instance did not say how large the file is".into()),
            )));
        };
        let size = std::str::from_utf8(&head[..at])
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .ok_or_else(|| AdapterError::Decode("the file's size is not a number".into()))?;
        if size > max {
            return Ok(Err(FileRefusal::TooLarge(size)));
        }
        head.drain(..=at);
        Ok(Ok(GuestDownload {
            size,
            first: head,
            output,
        }))
    }

    async fn write_guest_file(
        &self,
        file: &GuestFile,
        size: u64,
        replace: bool,
        suffix: &str,
    ) -> Result<GuestUpload, AdapterError> {
        let more = [
            size.to_string(),
            if replace { "replace" } else { "new" }.to_owned(),
            suffix.to_owned(),
            file.uid.to_string(),
        ];
        let run = self
            .run_program(&file.request(WRITE_FILE, &more), COPY_STALL)
            .await?;
        let (tx, ended) = oneshot::channel();
        let end = run.ended;
        tokio::spawn(async move {
            let _ = tx.send(match end.await {
                Ok(e) => refusal(e.exit, &e.errors),
                Err(_) => Err(FileRefusal::Failed(lost().to_string())),
            });
        });
        Ok(GuestUpload {
            input: Some(run.input),
            output: run.output,
            ended,
        })
    }
}

// ---- provider ---------------------------------------------------------------------------------

impl Provider {
    /// Installs `packages` in a running, Apelora-owned instance with its own package manager, as
    /// its root user, and records them on the instance. Packages it has already are left as they
    /// are, so it may be repeated. The guest gets `answer` to run its first program, and the
    /// installation `budget`.
    pub async fn install_packages(
        &self,
        project: &str,
        name: &str,
        packages: &[String],
        answer: Duration,
        budget: Duration,
    ) -> Result<Result<(), PackageFailure>, AdapterError> {
        self.mock_fence().await?;
        if !is_valid_name(project)
            || !is_valid_name(name)
            || packages.is_empty()
            || !packages.iter().all(|p| is_valid_package(p))
        {
            return Err(AdapterError::InvalidConfig(
                "invalid project, instance or package name".into(),
            ));
        }
        let done = match self {
            Provider::Mock(m) => m.install_packages(project, name, packages)?,
            Provider::Incus(c) => {
                c.install_packages(project, name, packages, answer, budget)
                    .await?
            }
        };
        if let Err(why) = done {
            return Ok(Err(why));
        }
        let before = self
            .instance(project, name)
            .await?
            .map(|s| s.packages)
            .unwrap_or_default();
        self.record_packages(project, name, &label(&before, packages))
            .await?;
        Ok(Ok(()))
    }

    /// Records the packages an instance has; an empty `packages` forgets them.
    pub(crate) async fn record_packages(
        &self,
        project: &str,
        name: &str,
        packages: &str,
    ) -> Result<(), AdapterError> {
        self.mock_fence().await?;
        match self {
            Provider::Mock(m) => m.record_packages(project, name, packages),
            Provider::Incus(c) => c.record_packages(project, name, packages).await,
        }
    }

    /// Reads a file in a running, Apelora-owned instance as `file.uid`. Nothing here decides who
    /// may do it: the control plane does.
    pub async fn read_guest_file(
        &self,
        file: &GuestFile,
        max: u64,
    ) -> Result<Result<GuestDownload, FileRefusal>, AdapterError> {
        self.mock_fence().await?;
        file.check()?;
        match self {
            Provider::Mock(m) => m.read_guest_file(file, max),
            Provider::Incus(c) => c.read_guest_file(file, max).await,
        }
    }

    /// Writes `size` bytes to a file in a running, Apelora-owned instance as `file.uid`. The file
    /// appears, or changes, only once all of them have arrived. `suffix` is random: it names the
    /// file beside it that takes the bytes until then.
    pub async fn write_guest_file(
        &self,
        file: &GuestFile,
        size: u64,
        replace: bool,
        suffix: &str,
    ) -> Result<GuestUpload, AdapterError> {
        self.mock_fence().await?;
        file.check()?;
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(AdapterError::InvalidConfig("invalid file suffix".into()));
        }
        match self {
            Provider::Mock(m) => m.write_guest_file(file, size, replace),
            Provider::Incus(c) => c.write_guest_file(file, size, replace, suffix).await,
        }
    }
}

// ---- mock -------------------------------------------------------------------------------------

/// What the mock's instances hold: files people copied, and packages.
#[derive(Debug, Default)]
pub struct MockGuests {
    /// Files by `<project>/<name>` and path.
    pub files: BTreeMap<(String, String), Vec<u8>>,
    /// Every installation asked for: the instance and the packages.
    pub installs: Vec<(String, Vec<String>)>,
    /// What an installation in an instance (by name) fails with (tests).
    pub install_failures: BTreeMap<String, PackageFailure>,
}

/// Folders every mock instance has. Only root can write to more than the first two.
const MOCK_FOLDERS: [&str; 5] = ["/tmp", "/var/tmp", "/", "/etc", "/root"];

impl MockIncus {
    pub fn guests(&self) -> std::sync::MutexGuard<'_, MockGuests> {
        self.guests.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn running(&self, project: &str, name: &str) -> Result<(), AdapterError> {
        match self.find(project, name) {
            None => Err(AdapterError::NotFound(format!("instance {project}/{name}"))),
            Some(i) if !i.instance.managed => Err(AdapterError::Api {
                status: 409,
                message: "the instance is not managed by Apelora".into(),
            }),
            Some(i) if i.instance.status != "Running" => Err(AdapterError::Api {
                status: 409,
                message: format!("the instance is {}", i.instance.status.to_lowercase()),
            }),
            Some(_) => Ok(()),
        }
    }

    fn install_packages(
        &self,
        project: &str,
        name: &str,
        packages: &[String],
    ) -> Result<Result<(), PackageFailure>, AdapterError> {
        self.running(project, name)?;
        let mut g = self.guests();
        g.installs.push((name.to_owned(), packages.to_vec()));
        Ok(match g.install_failures.get(name) {
            Some(why) => Err(why.clone()),
            None => Ok(()),
        })
    }

    fn record_packages(
        &self,
        project: &str,
        name: &str,
        packages: &str,
    ) -> Result<(), AdapterError> {
        let mut all = self.lock();
        let i = all
            .iter_mut()
            .find(|i| i.instance.project == project && i.instance.name == name)
            .ok_or_else(|| AdapterError::NotFound(format!("instance {project}/{name}")))?;
        i.instance.packages = apelora_domain::packages::installed(Some(packages));
        Ok(())
    }

    fn read_guest_file(
        &self,
        file: &GuestFile,
        max: u64,
    ) -> Result<Result<GuestDownload, FileRefusal>, AdapterError> {
        self.running(&file.project, &file.name)?;
        if MOCK_FOLDERS.contains(&file.path.as_str()) {
            return Ok(Err(FileRefusal::NotAFile));
        }
        if file.uid != 0 && file.path.starts_with("/root/") {
            return Ok(Err(FileRefusal::Denied));
        }
        let key = (format!("{}/{}", file.project, file.name), file.path.clone());
        let Some(content) = self.guests().files.get(&key).cloned() else {
            return Ok(Err(FileRefusal::NotFound));
        };
        let size = content.len() as u64;
        if size > max {
            return Ok(Err(FileRefusal::TooLarge(size)));
        }
        let (tx, output) = mpsc::channel(8);
        tokio::spawn(async move {
            for piece in content.chunks(crate::MAX_CHUNK) {
                if tx.send(piece.to_vec()).await.is_err() {
                    return;
                }
            }
        });
        Ok(Ok(GuestDownload {
            size,
            first: Vec::new(),
            output,
        }))
    }

    fn write_guest_file(
        &self,
        file: &GuestFile,
        size: u64,
        replace: bool,
    ) -> Result<GuestUpload, AdapterError> {
        self.running(&file.project, &file.name)?;
        let key = (format!("{}/{}", file.project, file.name), file.path.clone());
        let folder = match file.path.rsplit_once('/') {
            Some(("", _)) | None => "/",
            Some((folder, _)) => folder,
        };
        let refused = if MOCK_FOLDERS.contains(&file.path.as_str()) {
            Some(FileRefusal::NotAFile)
        } else if !MOCK_FOLDERS.contains(&folder) {
            Some(FileRefusal::NoFolder)
        } else if file.uid != 0 && !MOCK_FOLDERS[..2].contains(&folder) {
            Some(FileRefusal::Denied)
        } else if !replace && self.guests().files.contains_key(&key) {
            Some(FileRefusal::Exists)
        } else {
            None
        };
        let (input, mut bytes) = mpsc::channel::<Vec<u8>>(8);
        let (out, output) = mpsc::channel(1);
        let (tx, ended) = oneshot::channel();
        let guests = self.guests.clone();
        tokio::spawn(async move {
            let _open = out;
            if let Some(why) = refused {
                let _ = tx.send(Err(why));
                return;
            }
            let mut content = Vec::new();
            while let Some(b) = bytes.recv().await {
                content.extend_from_slice(&b);
            }
            let _ = tx.send(if content.len() as u64 == size {
                guests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .files
                    .insert(key, content);
                Ok(())
            } else {
                Err(FileRefusal::Incomplete)
            });
        });
        Ok(GuestUpload {
            input: Some(input),
            output,
            ended,
        })
    }
}
