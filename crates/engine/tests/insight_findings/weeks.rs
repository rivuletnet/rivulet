//! What is kept on the disk stops growing however long the kernel runs.
use super::*;
use std::{collections::BTreeMap, path::Path};

const DAY: u64 = 24 * 60 * MINUTE;

/// Bytes and files below `dir`, by the top directory or file. The file of
/// the problems is limited by its lines instead: 2800.
fn sizes(dir: &Path) -> BTreeMap<String, (u64, usize)> {
    fn add(path: &Path, sum: &mut (u64, usize)) {
        let Ok(meta) = std::fs::metadata(path) else {
            return; // A temporary file went.
        };
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                add(&entry.unwrap().path(), sum);
            }
        } else if !path.ends_with("problems.jsonl") {
            *sum = (sum.0 + meta.len(), sum.1 + 1);
        }
    }
    let mut sizes = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let sum = sizes
            .entry(entry.file_name().into_string().unwrap())
            .or_default();
        add(&entry.path(), sum);
    }
    sizes
}

/// Two months, with new sites every day and one that fails, over two
/// networks. The longest anything is kept is 35 days.
#[tokio::test]
async fn months_of_use_leave_no_more_than_the_longest_period_kept() {
    let s = Scenario::start().await;
    let state = s.f.dir.path().join("state");
    let mut seen = BTreeMap::new();
    for day in 0..=75 {
        for part in 0..4 {
            s.now
                .store(s.hour + day * DAY + part * DAY / 4, Ordering::SeqCst);
            s.switch(if part % 2 == 0 { cellular() } else { wifi() })
                .await;
            let site = format!("site{day}-{part}.test");
            s.flows(&domain(&site, 443), 2, 0, false).await;
            s.flows(&domain("down.b.test", 443), 4, 0, true).await;
            s.findings().await;
        }
        if day % 15 == 0 {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            seen.insert(day, sizes(&state));
        }
    }
    for (name, (bytes, files)) in &seen[&75] {
        let (before, count) = seen[&45].get(name).copied().unwrap_or_default();
        assert!(
            *files <= count + 1 && *bytes <= before + before / 10 + 1024,
            "{name} grows: {seen:#?}"
        );
    }
}
