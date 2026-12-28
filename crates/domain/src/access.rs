// SPDX-License-Identifier: AGPL-3.0-only
//! Interactive access to a running module (terminal, PowerShell, remote desktop): which
//! kinds a module offers and whether the instance can take a session right now. Pure; the
//! control plane adds the caller's permissions, the approval rule and the session limits.

use serde::{Deserialize, Serialize};

/// The operating system inside a module, from its catalog class (never guessed from names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum GuestOs {
    #[default]
    Linux,
    Windows,
}

/// The port the remote desktop relay connects to inside a Windows guest. It is reached only from
/// inside the guest (loopback), never published on a network.
pub const RDP_PORT: u16 = 3389;

/// The relay a remote desktop session starts in a Windows guest: Windows PowerShell connects to
/// the guest's own RDP port on loopback and copies bytes between that connection and its
/// standard input and output, which Incus carries to the control plane (non-interactive exec,
/// so the bytes pass unchanged). Fixed text: nothing a caller sends is put into it.
pub const RDP_RELAY: [&str; 6] = [
    "powershell.exe",
    "-NoLogo",
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    "$c=[Net.Sockets.TcpClient]::new('127.0.0.1',3389);$n=$c.GetStream();$i=[Console]::OpenStandardInput();$o=[Console]::OpenStandardOutput();$a=$i.CopyToAsync($n);$b=$n.CopyToAsync($o);[void][Threading.Tasks.Task]::WaitAny($a,$b);$c.Close()",
];

/// What a person can open on a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum SessionKind {
    /// A shell in a Linux module, through the Incus exec channel.
    Terminal,
    /// The same shell as the module's root user, under a permission of its own.
    RootTerminal,
    /// Local clients, each started directly even on images without a shell.
    ValkeyCli,
    Psql,
    Mysql,
    /// PowerShell in a Windows module, through the Incus exec channel (needs the guest agent).
    Powershell,
    /// A remote desktop, through the control plane's RDP gateway.
    Rdp,
}

impl SessionKind {
    pub const ALL: [SessionKind; 7] = [
        SessionKind::Terminal,
        SessionKind::RootTerminal,
        SessionKind::ValkeyCli,
        SessionKind::Psql,
        SessionKind::Mysql,
        SessionKind::Powershell,
        SessionKind::Rdp,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SessionKind::Terminal => "terminal",
            SessionKind::RootTerminal => "root-terminal",
            SessionKind::ValkeyCli => "valkey-cli",
            SessionKind::Psql => "psql",
            SessionKind::Mysql => "mysql",
            SessionKind::Powershell => "powershell",
            SessionKind::Rdp => "rdp",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// The permission that opens this kind of session.
    pub fn permission(self) -> &'static str {
        match self {
            SessionKind::Terminal
            | SessionKind::ValkeyCli
            | SessionKind::Psql
            | SessionKind::Mysql
            | SessionKind::Powershell => "instance.console",
            SessionKind::RootTerminal => "instance.root",
            SessionKind::Rdp => "instance.desktop",
        }
    }

    /// A shell that every Linux module is expected to have, unlike the optional clients.
    pub fn is_shell(self) -> bool {
        matches!(self, SessionKind::Terminal | SessionKind::RootTerminal)
    }

    /// The programs a Linux session of this kind may run, the preferred one first; empty for the
    /// kinds of a Windows module.
    pub fn programs(self) -> &'static [&'static str] {
        match self {
            SessionKind::Terminal | SessionKind::RootTerminal => &[
                "/bin/sh",
                "/usr/bin/sh",
                "/bin/bash",
                "/bin/ash",
                "/bin/dash",
            ],
            SessionKind::ValkeyCli => &["/usr/local/bin/valkey-cli", "/usr/bin/valkey-cli"],
            SessionKind::Psql => &["/usr/bin/psql", "/usr/local/bin/psql"],
            SessionKind::Mysql => &["/usr/bin/mysql", "/usr/local/bin/mysql", "/usr/bin/mariadb"],
            SessionKind::Powershell | SessionKind::Rdp => &[],
        }
    }

    /// The kinds a module with this guest operating system offers.
    pub fn offered_for(os: GuestOs) -> &'static [SessionKind] {
        match os {
            GuestOs::Linux => &[
                SessionKind::Terminal,
                SessionKind::RootTerminal,
                SessionKind::ValkeyCli,
                SessionKind::Psql,
                SessionKind::Mysql,
            ],
            GuestOs::Windows => &[SessionKind::Powershell, SessionKind::Rdp],
        }
    }

    /// The program an exec session starts (Linux: a POSIX shell; Windows: Windows PowerShell;
    /// remote desktop: the relay to the guest's RDP port, [`RDP_RELAY`]).
    pub fn command(self) -> Option<&'static [&'static str]> {
        match self {
            SessionKind::Terminal | SessionKind::RootTerminal => Some(&["/bin/sh"]),
            SessionKind::ValkeyCli => Some(&["/usr/local/bin/valkey-cli", "-h", "127.0.0.1"]),
            SessionKind::Psql => Some(&["/usr/bin/psql", "-X", "-h", "127.0.0.1", "-W"]),
            SessionKind::Mysql => Some(&[
                "/usr/bin/mysql",
                "--no-defaults",
                "--host=127.0.0.1",
                "--password",
            ]),
            SessionKind::Powershell => Some(&["powershell.exe", "-NoLogo"]),
            SessionKind::Rdp => Some(&RDP_RELAY),
        }
    }

    /// Whether the session runs with a terminal. A remote desktop carries a byte stream that a
    /// terminal would alter, so it runs without one.
    pub fn interactive(self) -> bool {
        self != SessionKind::Rdp
    }
}

/// What the control plane could establish about the instance and its own setup.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Incus could be read just now; without that nothing about the instance is known.
    pub observed: bool,
    /// The instance exists, carries Apelora's marker and belongs to this application.
    pub found: bool,
    /// Incus status, e.g. `Running`.
    pub status: String,
    /// The instance's cluster member cannot be reached.
    pub unreachable: bool,
    /// The control plane has an RDP gateway configured.
    pub rdp_gateway: bool,
    /// The operator has turned PowerShell sessions on. They are off by default because they
    /// have not been verified against a Windows guest.
    pub powershell: bool,
}

/// `Ok` when a session of this kind can be opened on the instance now, else why not.
pub fn availability(kind: SessionKind, facts: &Facts) -> Result<(), String> {
    if !facts.observed {
        return Err("Incus cannot be read, so the instance's state is unknown".into());
    }
    if !facts.found {
        return Err("this instance does not exist or is not managed by Apelora".into());
    }
    if facts.unreachable {
        return Err("its cluster member cannot be reached".into());
    }
    if facts.status != "Running" {
        return Err(format!(
            "the instance is {}; start the application first",
            facts.status.to_lowercase()
        ));
    }
    if kind == SessionKind::Powershell && !facts.powershell {
        return Err(
            "PowerShell sessions are not turned on: they have not been verified against a Windows guest"
                .into(),
        );
    }
    if kind == SessionKind::Rdp && !facts.rdp_gateway {
        return Err("the remote desktop gateway is not set up on this control plane".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Facts {
        Facts {
            observed: true,
            found: true,
            status: "Running".into(),
            unreachable: false,
            rdp_gateway: false,
            powershell: false,
        }
    }

    #[test]
    fn each_operating_system_offers_its_own_kinds() {
        assert_eq!(
            SessionKind::offered_for(GuestOs::Linux),
            &[
                SessionKind::Terminal,
                SessionKind::RootTerminal,
                SessionKind::ValkeyCli,
                SessionKind::Psql,
                SessionKind::Mysql
            ]
        );
        assert_eq!(
            SessionKind::offered_for(GuestOs::Windows),
            &[SessionKind::Powershell, SessionKind::Rdp]
        );
    }

    #[test]
    fn kinds_map_to_permissions_and_round_trip() {
        for k in SessionKind::ALL {
            assert_eq!(SessionKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(SessionKind::Terminal.permission(), "instance.console");
        assert_eq!(SessionKind::RootTerminal.permission(), "instance.root");
        assert_eq!(SessionKind::Powershell.permission(), "instance.console");
        assert_eq!(SessionKind::Rdp.permission(), "instance.desktop");
        assert!(!SessionKind::Rdp.interactive());
        assert!(SessionKind::Terminal.interactive() && SessionKind::Powershell.interactive());
        assert_eq!(SessionKind::Terminal.command(), Some(&["/bin/sh"][..]));
        assert_eq!(
            SessionKind::Powershell.command(),
            Some(&["powershell.exe", "-NoLogo"][..])
        );
        assert_eq!(SessionKind::parse("ssh"), None);
    }

    #[test]
    fn a_linux_session_starts_only_the_programs_listed_for_its_kind() {
        let shells: &[&str] = &[
            "/bin/sh",
            "/usr/bin/sh",
            "/bin/bash",
            "/bin/ash",
            "/bin/dash",
        ];
        for (kind, programs) in [
            (SessionKind::Terminal, shells),
            (SessionKind::RootTerminal, shells),
            (
                SessionKind::ValkeyCli,
                &["/usr/local/bin/valkey-cli", "/usr/bin/valkey-cli"],
            ),
            (SessionKind::Psql, &["/usr/bin/psql", "/usr/local/bin/psql"]),
            (
                SessionKind::Mysql,
                &["/usr/bin/mysql", "/usr/local/bin/mysql", "/usr/bin/mariadb"],
            ),
        ] {
            assert_eq!(kind.programs(), programs, "{kind:?}");
            let command = kind.command().expect("a command");
            assert_eq!(command[0], programs[0], "{kind:?} starts the preferred one");
        }
        for kind in SessionKind::offered_for(GuestOs::Windows) {
            assert!(kind.programs().is_empty(), "{kind:?} has no Linux program");
        }
    }

    #[test]
    fn only_the_two_terminals_are_shells() {
        for kind in SessionKind::ALL {
            let shell = matches!(kind.as_str(), "terminal" | "root-terminal");
            assert_eq!(kind.is_shell(), shell, "{kind:?}");
        }
    }

    #[test]
    fn only_a_running_observed_instance_takes_a_session() {
        assert_eq!(availability(SessionKind::Terminal, &running()), Ok(()));
        let mut f = running();
        f.observed = false;
        assert!(
            availability(SessionKind::Terminal, &f)
                .expect_err("refused")
                .contains("unknown")
        );
        let mut f = running();
        f.found = false;
        assert!(availability(SessionKind::Terminal, &f).is_err());
        let mut f = running();
        f.unreachable = true;
        assert!(
            availability(SessionKind::Terminal, &f)
                .expect_err("refused")
                .contains("member")
        );
        let mut f = running();
        f.status = "Stopped".into();
        assert!(
            availability(SessionKind::Terminal, &f)
                .expect_err("refused")
                .contains("stopped")
        );
    }

    #[test]
    fn powershell_is_off_until_the_operator_turns_it_on() {
        let off = running();
        assert!(
            availability(SessionKind::Powershell, &off)
                .expect_err("refused")
                .contains("not turned on")
        );
        let mut on = running();
        on.powershell = true;
        assert_eq!(availability(SessionKind::Powershell, &on), Ok(()));
        assert_eq!(
            availability(SessionKind::Terminal, &off),
            Ok(()),
            "the terminal is not affected"
        );
    }

    #[test]
    fn the_remote_desktop_relay_is_fixed_and_reaches_only_the_guests_own_port() {
        let relay = SessionKind::Rdp.command().expect("relay");
        assert_eq!(relay[0], "powershell.exe");
        let script = relay.last().expect("script");
        assert!(
            script.contains(&format!("'127.0.0.1',{RDP_PORT}")),
            "{script}"
        );
        assert!(relay.iter().all(|a| a.len() <= 1024));
    }

    #[test]
    fn remote_desktop_needs_the_gateway() {
        assert!(
            availability(SessionKind::Rdp, &running())
                .expect_err("refused")
                .contains("gateway")
        );
        let mut f = running();
        f.rdp_gateway = true;
        assert_eq!(availability(SessionKind::Rdp, &f), Ok(()));
    }
}
