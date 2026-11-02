//! The stub: a shell started beside the first command, in a group of its
//! own, that outlives this process to kill every group its commands left.
//! It is told each group as a command starts in it, and told to forget it
//! once it empties, for an empty group's id may come to name another's
//! group. However this process ends, even killed, its end of the stub's
//! input closes; the stub then kills every group it was told and not told to
//! forget, and exits.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Reads `+<group>` and `-<group>` lines until its input closes. A signal
/// meant for this process's terminal does not stop it.
const SCRIPT: &str = r#"trap '' INT TERM HUP
groups=' '
while IFS= read -r line; do
  case $line in
    +*) groups="$groups${line#+} " ;;
    -*) g=${line#-}; groups="${groups%% $g *} ${groups#* $g }" ;;
  esac
done
for g in $groups; do kill -KILL -- "-$g" 2>/dev/null; done
"#;

/// How often the groups that emptied are forgotten.
const PRUNE: Duration = Duration::from_secs(2);

static STUB: OnceLock<Option<Mutex<Stub>>> = OnceLock::new();

/// Has `group`, a command's process group, killed once this process is gone,
/// with whatever is left in it then.
pub(super) fn watch(group: i32) {
    let Some(stub) = STUB.get_or_init(start).as_ref() else {
        return;
    };
    stub.lock().expect("stub lock poisoned").watch(group);
}

fn start() -> Option<Mutex<Stub>> {
    let stub = Stub::spawn()
        .inspect_err(|err| eprintln!("warning: commands will outlive this process: {err}"))
        .ok()?;
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(PRUNE);
            if let Some(stub) = STUB.get().and_then(Option::as_ref) {
                stub.lock().expect("stub lock poisoned").prune();
            }
        }
    });
    Some(Mutex::new(stub))
}

struct Stub {
    input: ChildStdin,
    groups: BTreeSet<i32>,
}

impl Stub {
    fn spawn() -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("sh")
            .args(["-c", SCRIPT])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child.stdin.take().expect("the stub's input is piped");
        Ok(Self {
            input,
            groups: BTreeSet::new(),
        })
    }

    fn watch(&mut self, group: i32) {
        self.prune();
        if self.groups.insert(group) {
            let _ = writeln!(self.input, "+{group}");
        }
    }

    /// Forgets the groups no process is left in, or that are no longer this
    /// process's to signal.
    fn prune(&mut self) {
        // SAFETY: signal 0 only checks that the group exists and may be
        // signalled.
        let gone: Vec<i32> = (self.groups.iter().copied())
            .filter(|&group| unsafe { libc::killpg(group, 0) } != 0)
            .collect();
        for group in gone {
            self.groups.remove(&group);
            let _ = writeln!(self.input, "-{group}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Child;

    /// A process sleeping in a group of its own; its pid names the group.
    fn sleeper() -> Child {
        use std::os::unix::process::CommandExt;
        Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    fn group(child: &Child) -> i32 {
        i32::try_from(child.id()).unwrap()
    }

    /// Whether `child` exits, and is reaped, within two seconds.
    fn exits(child: &mut Child) -> bool {
        for _ in 0..200 {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn once_its_input_closes_the_stub_kills_what_it_was_told_and_not_told_to_forget() {
        let (mut kept, mut forgotten) = (sleeper(), sleeper());
        let mut stub = Stub::spawn().unwrap();
        stub.watch(group(&kept));
        stub.watch(group(&forgotten));
        writeln!(stub.input, "-{}", group(&forgotten)).unwrap();

        drop(stub);
        assert!(exits(&mut kept), "a watched group outlived its owner");
        assert!(!exits(&mut forgotten), "a forgotten group was killed");
        forgotten.kill().unwrap();
    }

    #[test]
    fn a_group_that_emptied_is_forgotten() {
        let mut gone = sleeper();
        let mut stub = Stub::spawn().unwrap();
        stub.watch(group(&gone));
        gone.kill().unwrap();
        gone.wait().unwrap();

        stub.prune();
        assert!(stub.groups.is_empty());
    }
}
