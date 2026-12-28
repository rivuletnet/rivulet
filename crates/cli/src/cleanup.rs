//! `rivulet cleanup`: reverts the system changes a crashed daemon left
//! behind, from the change journal in the state directory.
use crate::{Failure, block, paths::Paths, print, supervise::read_status};

/// Runs the cleanup for the state directory in `paths`. Refused while a
/// daemon using the same state directory runs: its changes are still in use.
pub(crate) fn run(paths: &Paths, json: bool) -> Result<(), Failure> {
    let state_dir = &paths.state_dir;
    let result = rivulet_tun::cleanup(state_dir);
    if let Err(e @ rivulet_tun::Error::JournalInUse(_)) = &result {
        return Err(Failure::new(format!(
            "{e}; stop the daemon first, it undoes its own changes when it exits"
        )));
    }
    // Whatever is wrong with the journal, the network must come back.
    let lifted = block::lift(&paths.runtime_dir, read_status(state_dir).as_ref());
    let mut report = result.map_err(|e| Failure::new(format!("cleanup failed: {e}")))?;
    if let Some(lifted) = lifted? {
        report
            .reverted
            .push("the refusal of traffic (block_when_down)".into());
        report.warnings.push(lifted.into());
    }
    let failed: Vec<(String, String)> = report
        .failed
        .iter()
        .map(|f| (f.change.clone(), f.error.to_string()))
        .collect();
    if json {
        let value = serde_json::json!({
            "reverted": report.reverted,
            "warnings": report.warnings,
            "failed": failed
                .iter()
                .map(|(change, error)| serde_json::json!({ "change": change, "error": error }))
                .collect::<Vec<_>>(),
        });
        if !failed.is_empty() {
            return Err(Failure::new(
                "some changes could not be reverted; they stay in the journal for the next cleanup",
            )
            .with_data(value));
        }
        print(&format!(
            "{}\n",
            serde_json::to_string_pretty(&value).unwrap()
        ))?;
    } else {
        let mut text = String::new();
        if report.reverted.is_empty() && failed.is_empty() {
            text.push_str("nothing to clean up\n");
        }
        for change in &report.reverted {
            text.push_str(&format!("reverted: {change}\n"));
        }
        for warning in &report.warnings {
            text.push_str(&format!("warning: {warning}\n"));
        }
        for (change, error) in &failed {
            text.push_str(&format!("failed: {change}: {error}\n"));
        }
        print(&text)?;
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(Failure::new(
            "some changes could not be reverted; they stay in the journal for the next cleanup",
        ))
    }
}
