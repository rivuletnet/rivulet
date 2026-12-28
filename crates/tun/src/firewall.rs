//! Letting other computers reach a port of this process.
use crate::{Error, Journal};

/// A port other computers may connect to, for as long as this lives. Only the
/// firewall of Windows needs to be told, and only a service or an
/// administrator can; the rule is journaled and names this program alone.
#[derive(Debug)]
pub struct OpenPort {
    #[cfg(windows)]
    journal: Journal,
    #[cfg(windows)]
    id: crate::journal::EntryId,
    #[cfg(windows)]
    rule: String,
}

#[cfg(windows)]
impl OpenPort {
    /// Opens TCP `port`; nothing when this process may not. Blocks for a
    /// fraction of a second, and so does dropping it.
    pub fn new(journal: &Journal, port: u16) -> Result<Option<Self>, Error> {
        if !rivulet_windows::user::is_elevated() {
            return Ok(None);
        }
        let program = std::env::current_exe().map_err(Error::at("find this program"))?;
        let rule = format!("Rivulet paired devices TCP {port}");
        let id = journal.record(crate::journal::Change::FirewallRule { name: rule.clone() })?;
        // Dropped, it takes back whatever became of the rule.
        let open = Self {
            journal: journal.clone(),
            id,
            rule,
        };
        rivulet_windows::firewall::allow_tcp(&open.rule, &program, port)
            .map_err(Error::at("add a firewall rule"))?;
        Ok(Some(open))
    }
}

#[cfg(windows)]
impl Drop for OpenPort {
    fn drop(&mut self) {
        // One that stays is in the journal for the next cleanup.
        if rivulet_windows::firewall::remove(&self.rule).is_ok() {
            let _ = self.journal.forget(self.id);
        }
    }
}

#[cfg(not(windows))]
impl OpenPort {
    /// Nothing to do.
    pub fn new(_: &Journal, _: u16) -> Result<Option<Self>, Error> {
        Ok(None)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_rule_goes_with_the_port_and_after_a_crash() {
        if !rivulet_windows::user::is_elevated() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let there = |port| {
            let name = format!("name=Rivulet paired devices TCP {port}");
            std::process::Command::new("netsh")
                .args(["advfirewall", "firewall", "show", "rule", &name])
                .output()
                .unwrap()
                .status
                .success()
        };
        let (journal, _) = Journal::open(dir.path()).unwrap();
        let open = OpenPort::new(&journal, 47843).unwrap().unwrap();
        assert!(there(47843));
        drop(open);
        assert!(!there(47843));

        // What a process that is killed leaves behind.
        std::mem::forget(OpenPort::new(&journal, 47844).unwrap());
        // This process still holds that journal, so a copy is cleaned up.
        let after = tempfile::tempdir().unwrap();
        std::fs::copy(journal.path(), after.path().join("tun-journal.json")).unwrap();
        assert!(there(47844));
        let report = crate::cleanup(after.path()).unwrap();
        assert!(report.is_clean());
        assert_eq!(report.reverted.len(), 1);
        assert!(!there(47844));
    }
}
