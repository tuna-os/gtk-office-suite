//! Bot commands: the management channel every bridge understands.
//!
//! In the management room (the DM with the bridge bot) commands are sent as
//! plain text; anywhere else they need the bridge's command prefix (`!wa`).

/// A bridgev2 bot command the palette offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    /// Command name.
    pub name: &'static str,
    /// Argument placeholder, empty when there are none.
    pub args: &'static str,
    /// One-line description (English; the app translates).
    pub description: &'static str,
    /// Whether it only makes sense inside a portal room.
    pub portal_only: bool,
}

/// The bridgev2 commands Mandelbrot offers by default. Bridges that are not
/// bridgev2 get their list from their own `help` output instead.
pub const BRIDGEV2_COMMANDS: &[Command] = &[
    Command {
        name: "help",
        args: "",
        description: "Show the bridge's commands",
        portal_only: false,
    },
    Command {
        name: "login",
        args: "[flow]",
        description: "Log in to the network",
        portal_only: false,
    },
    Command {
        name: "relogin",
        args: "<login ID> [flow]",
        description: "Log in again to an existing login",
        portal_only: false,
    },
    Command {
        name: "list-logins",
        args: "",
        description: "List your logins and their state",
        portal_only: false,
    },
    Command {
        name: "logout",
        args: "<login ID>",
        description: "Log out",
        portal_only: false,
    },
    Command {
        name: "set-preferred-login",
        args: "<login ID>",
        description: "Pick the login used in this room",
        portal_only: true,
    },
    Command {
        name: "search",
        args: "<query>",
        description: "Search the network's users",
        portal_only: false,
    },
    Command {
        name: "resolve-identifier",
        args: "<identifier>",
        description: "Look up a phone number or username",
        portal_only: false,
    },
    Command {
        name: "start-chat",
        args: "<identifier>",
        description: "Start a chat",
        portal_only: false,
    },
    Command {
        name: "create-group",
        args: "",
        description: "Create a group on the network from this room",
        portal_only: false,
    },
    Command {
        name: "sync-portal",
        args: "",
        description: "Resync this chat's info",
        portal_only: true,
    },
    Command {
        name: "set-relay",
        args: "",
        description: "Relay messages of users without a login through yours",
        portal_only: true,
    },
    Command {
        name: "unset-relay",
        args: "",
        description: "Stop relaying in this room",
        portal_only: true,
    },
    Command {
        name: "login-matrix",
        args: "<access token>",
        description: "Enable double puppeting",
        portal_only: false,
    },
    Command {
        name: "ping-matrix",
        args: "",
        description: "Check double puppeting",
        portal_only: false,
    },
    Command {
        name: "logout-matrix",
        args: "",
        description: "Disable double puppeting",
        portal_only: false,
    },
    Command {
        name: "delete-portal",
        args: "",
        description: "Remove this chat from the bridge",
        portal_only: true,
    },
    Command {
        name: "cancel",
        args: "",
        description: "Cancel the command in progress",
        portal_only: false,
    },
];

/// The message body to send for `command args…`.
///
/// `prefix` is the bridge's command prefix; it is only added outside the
/// management room.
pub fn body(command: &str, args: &[&str], prefix: &str, in_management_room: bool) -> String {
    let mut out = String::new();
    if !in_management_room && !prefix.is_empty() {
        out.push_str(prefix);
        out.push(' ');
    }
    out.push_str(command);
    for arg in args {
        out.push(' ');
        out.push_str(arg);
    }
    out
}

/// Looks up a known command.
pub fn find(name: &str) -> Option<&'static Command> {
    BRIDGEV2_COMMANDS.iter().find(|c| c.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies() {
        assert_eq!(body("list-logins", &[], "!wa", true), "list-logins");
        assert_eq!(body("set-relay", &[], "!wa", false), "!wa set-relay");
        assert_eq!(
            body("start-chat", &["+15550100"], "!signal", true),
            "start-chat +15550100"
        );
        assert_eq!(
            body("login-matrix", &["syt_token"], "", true),
            "login-matrix syt_token"
        );
        assert!(find("login").is_some());
        assert!(find("ping-matrix").is_some());
        assert!(find("logout-matrix").is_some());
        assert!(find("version").is_none(), "bridgev2 has no version command");
        assert!(find("rm -rf").is_none());
    }

    #[test]
    fn command_names_are_unique() {
        let mut names: Vec<_> = BRIDGEV2_COMMANDS.iter().map(|c| c.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BRIDGEV2_COMMANDS.len());
    }
}
