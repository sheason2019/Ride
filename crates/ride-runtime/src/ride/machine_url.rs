//! Where a dispatch call runs, named in one string:
//!
//! ```text
//! <machine-code>@<random-id>:<machine-path>
//!      mq7f3a   @  a1b2c3d4  :  /home/user/work
//! ```
//!
//! Every dispatch tool names a machine this way, and names one always: a
//! machine is a machine whether it is another process's or this one's, so
//! there is no branch for "the daemon itself", and no name kept aside that a
//! call refers to instead. The machine code is the machine's own — read from
//! the system, the same on every restart — and the random id picks one of the
//! connections that machine is running, which is what tells two clients of one
//! machine apart. The path is the directory the call works in.
//!
//! The machine and its connections live in memory alone: what a machine is
//! serving now is known from the feeds that are open now, and nothing of it
//! outlives the process that served it.

use std::fmt;

/// The separator between a machine and the id of one of its connections.
const AT: char = '@';
/// The separator between a connection and the directory it works in.
const COLON: char = ':';

/// A dispatch target: which machine, which of its connections, and where on
/// it. See the module for the shape it is written in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineUrl {
    /// The machine's own code, from the system: `mq7f3a`.
    pub machine: String,
    /// The connection on that machine, which is what a call is placed on.
    pub connection: String,
    /// The directory the call works in.
    pub path: String,
}

impl MachineUrl {
    /// Reads `text` as a dispatch target.
    ///
    /// A machine and its connection are both required: a call that names no
    /// machine names no place to run, and one that names a machine but no
    /// connection of it has not said which of its connections to use. The
    /// path may be empty, and then the connection's own working directory
    /// serves.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("a machine URL is required: `<machine-code>@<random-id>:<path>`".into());
        }
        let (machine, rest) = text.split_once(AT).ok_or_else(|| {
            format!("`{text}` names no connection: `<machine-code>@{COLON_AFTER}<random-id>`")
        })?;
        let (connection, path) = rest.split_once(COLON).unwrap_or((rest, ""));
        if machine.trim().is_empty() {
            return Err(format!("`{text}` names no machine before `{AT}`"));
        }
        if connection.trim().is_empty() {
            return Err(format!("`{text}` names no connection after `{AT}`"));
        }
        Ok(Self {
            machine: machine.trim().to_string(),
            connection: connection.trim().to_string(),
            path: path.trim().to_string(),
        })
    }
}

/// The text after `@` in the error for a URL that names no connection.
const COLON_AFTER: &str = "@<random-id>";

impl fmt::Display for MachineUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}{AT}{}{COLON}{}",
            self.machine, self.connection, self.path
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(machine: &str, connection: &str, path: &str) -> MachineUrl {
        MachineUrl {
            machine: machine.into(),
            connection: connection.into(),
            path: path.into(),
        }
    }

    #[test]
    fn a_machine_its_connection_and_its_path_are_read_apart() {
        let read = MachineUrl::parse("mq7f3a@a1b2:/home/user/work").unwrap();
        assert_eq!(read, url("mq7f3a", "a1b2", "/home/user/work"));
    }

    /// A path is the whole of what follows the connection, `:` and all: a
    /// Windows drive letter or an argument-like path is not a separator.
    #[test]
    fn a_path_keeps_every_colon_after_the_connection() {
        let read = MachineUrl::parse("mq7f3a@a1b2:C:\\work\\a").unwrap();
        assert_eq!(read, url("mq7f3a", "a1b2", "C:\\work\\a"));
    }

    /// No path is not no place: the connection's own directory serves.
    #[test]
    fn a_url_without_a_path_leaves_it_empty() {
        let read = MachineUrl::parse("mq7f3a@a1b2").unwrap();
        assert_eq!(read, url("mq7f3a", "a1b2", ""));
        let read = MachineUrl::parse("mq7f3a@a1b2:").unwrap();
        assert_eq!(read, url("mq7f3a", "a1b2", ""));
    }

    /// A call must name a machine and a connection of it: neither is
    /// inferred, and a name of one is not a place to run anything.
    #[test]
    fn a_machine_and_a_connection_are_both_required() {
        for text in [
            "",
            "   ",
            "mq7f3a",
            "mq7f3a:",
            "/home/user/work",
            "@a1b2:/work",
        ] {
            assert!(
                MachineUrl::parse(text).is_err(),
                "`{text}` names no machine and connection"
            );
        }
        assert!(MachineUrl::parse("mq7f3a@:/work").is_err());
        assert!(MachineUrl::parse("mq7f3a@").is_err());
    }

    /// What is written comes back as what was read.
    #[test]
    fn a_url_written_out_reads_back_as_itself() {
        for text in [
            "mq7f3a@a1b2:/home/user/work",
            "mq7f3a@a1b2",
            "mq7f3a@a1b2:C:\\work",
        ] {
            let read = MachineUrl::parse(text).unwrap();
            assert_eq!(MachineUrl::parse(&read.to_string()).unwrap(), read);
        }
    }
}
