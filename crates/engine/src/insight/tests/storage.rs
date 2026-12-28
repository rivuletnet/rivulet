//! Deterministic storage faults, isolated from the user's state.
use super::*;
use std::fs;

fn slot_file(f: &Fixture) -> PathBuf {
    f.files().join(format!("5m-{}.bin", FRIDAY / HOUR_MS))
}

fn saved_flows(f: &Fixture) -> io::Result<Vec<u64>> {
    let history = f.insight.history(
        &InsightHistoryQuery {
            service: Some("youtube".into()),
            ..Default::default()
        },
        Some("net".into()),
        FRIDAY + 2 * HOUR_MS,
    )?;
    Ok(history
        .series
        .iter()
        .flat_map(|s| &s.points)
        .map(|p| p.counts.flows)
        .collect())
}

#[test]
fn a_failed_slot_write_keeps_the_interval_until_it_can_be_saved() {
    let mut f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    f.record(&flow, FRIDAY);
    let blocked = slot_file(&f).with_extension("bin.tmp");
    fs::create_dir(&blocked).unwrap();
    let at = FRIDAY + SLOT_MS;
    f.insight.record(&flow, at);
    assert!(f.insight.flush(at).is_err());
    assert_eq!(saved_flows(&f).unwrap(), [1, 1]);
    fs::remove_dir(blocked).unwrap();
    f.record(&flow, at + SLOT_MS);
    f.reopen();
    assert_eq!(saved_flows(&f).unwrap(), [1, 1, 1]);
    assert_eq!(f.services(at + SLOT_MS).rows[0].counts.flows, 3);
}

#[test]
fn a_failed_batch_only_retries_its_unsaved_parts() {
    let mut f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    f.record(&flow, FRIDAY);
    let at = FRIDAY + HOUR_MS;
    let day = (FRIDAY / DAY) as i64;
    let blocked = [
        f.files().join(format!("{}.tmp", reference::FILE)),
        f.files().join(format!("{}.tmp", hours::RENAMES_FILE)),
    ];
    for path in &blocked {
        fs::create_dir(path).unwrap();
    }
    f.insight.renamed([("tokyo", Some("tokyo-new"))], at);
    f.insight.record(&flow, at);
    assert!(f.insight.flush(at).is_err());
    for path in &blocked {
        fs::remove_dir(path).unwrap();
    }
    f.insight.flush(at).unwrap();
    f.reopen();
    assert_eq!(saved_flows(&f).unwrap(), [1, 1]);
    assert_eq!(hours::Renames::read(&f.files()).unwrap().list.len(), 1);
    assert_eq!(usual(&f, "youtube").1.flows, u64::from(SCALE));
    let mut saved = 0;
    hours::read_hours(&f.files(), day, &mut |_| {
        saved += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(saved, 1);
}

#[tokio::test(start_paused = true)]
async fn failed_directory_creation_retries_without_traffic_and_then_goes_idle() {
    use tokio::time::{Duration, timeout};

    let mut f = Fixture::new();
    fs::write(f.files(), b"not a directory").unwrap();
    let at = FRIDAY + HOUR_MS;
    f.insight.record(&sample("youtube", "tokyo", 40.0), FRIDAY);
    f.insight.tick(at);
    f.insight.wanted().await;
    assert!(f.insight.flush(at).is_err());
    fs::remove_file(f.files()).unwrap();
    let minute = Duration::from_secs(60);
    assert!(
        timeout(Duration::from_secs(1), f.insight.wanted())
            .await
            .is_err()
    );
    timeout(minute, f.insight.wanted()).await.unwrap();
    f.insight.flush(at).unwrap();
    assert!(timeout(minute, f.insight.wanted()).await.is_err());
    f.reopen();
    assert_eq!(saved_flows(&f).unwrap(), [1]);
    assert_eq!(usual(&f, "youtube").1.flows, u64::from(SCALE));
    let mut saved = 0;
    hours::read_hours(&f.files(), (FRIDAY / DAY) as i64, &mut |_| {
        saved += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(saved, 1);
}

#[test]
fn prolonged_write_failure_reports_eviction_and_keeps_the_latest_window() {
    let mut f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    let blocked = slot_file(&f).with_extension("bin.tmp");
    fs::create_dir_all(&blocked).unwrap();
    for index in 0..=WINDOW_SLOTS {
        let at = FRIDAY + SLOT_MS * index as u64;
        for _ in 0..=index {
            f.insight.record(&flow, at);
        }
        f.insight.tick(at + SLOT_MS);
        assert!(f.insight.flush(at + SLOT_MS).is_err());
    }
    let problems = f.insight.take_problems();
    assert_eq!(problems.len(), 1);
    assert_eq!(
        problems[0].problem,
        rivulet_control::StateProblemKind::SaveFailed
    );
    fs::remove_dir(blocked).unwrap();
    f.insight.flush(FRIDAY + HOUR_MS).unwrap();
    f.reopen();
    assert_eq!(saved_flows(&f).unwrap(), [2, 3, 4]);
}

#[test]
fn the_rename_history_still_reports_eviction_after_a_retry() {
    let f = Fixture::new();
    let blocked = f.files().join(format!("{}.tmp", hours::RENAMES_FILE));
    fs::create_dir_all(&blocked).unwrap();
    let names: Vec<_> = (0..hours::RENAMES + 2).map(|n| format!("old{n}")).collect();
    f.insight
        .renamed(names.iter().map(|name| (name.as_str(), None)), FRIDAY);
    assert!(f.insight.flush(FRIDAY).is_err());
    fs::remove_dir(blocked).unwrap();
    f.insight.flush(FRIDAY).unwrap();
    let saved = hours::Renames::read(&f.files()).unwrap();
    assert_eq!((saved.list.len(), saved.dropped), (hours::RENAMES, 2));
}

#[test]
fn an_unreadable_interval_is_not_an_empty_history() {
    let f = Fixture::new();
    fs::create_dir_all(slot_file(&f)).unwrap();
    assert!(saved_flows(&f).is_err());
    assert!(f.insight.export(None, FRIDAY + HOUR_MS).is_err());
    assert!(f.insight.report_services(FRIDAY, FRIDAY + HOUR_MS).is_err());
}

#[test]
fn a_newer_file_survives_without_blocking_the_next_hour() {
    let f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    f.record(&flow, FRIDAY);
    let path = slot_file(&f);
    let newer = b"RVI5\x09data";
    fs::write(&path, newer).unwrap();
    let next = FRIDAY + HOUR_MS;
    f.insight.record(&flow, next);
    assert!(f.insight.flush(next).is_err());
    f.insight.tick(next + SLOT_MS);
    assert!(f.insight.flush(next + SLOT_MS).is_err());
    assert_eq!(fs::read(path).unwrap(), newer);
    let next_hour = store::read_slots(&f.files(), next / HOUR_MS).unwrap();
    assert!(!next_hour.is_empty());
}

#[test]
fn a_broken_interval_does_not_hide_or_destroy_its_neighbors() {
    let mut f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    let path = slot_file(&f);
    f.record(&flow, FRIDAY);
    f.record(&flow, FRIDAY + SLOT_MS);
    let between = fs::metadata(&path).unwrap().len() as usize;
    f.record(&flow, FRIDAY + 2 * SLOT_MS);
    let mut bytes = fs::read(&path).unwrap();
    // A bad but correctly framed record in between, and a truncated tail.
    bytes.splice(between..between, [1, 0xff]);
    bytes.push(0x85);
    fs::write(&path, bytes).unwrap();
    assert_eq!(
        saved_flows(&f).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(f.insight.export(None, FRIDAY + 2 * SLOT_MS).is_err());
    // Reopening can still use the two valid intervals and the running one.
    let (restored, warning) = Insight::with_offset(f.dir.path(), false, Box::new(|_| 0));
    assert_eq!(warning.unwrap().store, rivulet_control::StateStore::Insight);
    assert_eq!(restored.current_window(FRIDAY + 2 * SLOT_MS).len(), 3);
    f.insight = restored;
    f.record(&flow, FRIDAY + 3 * SLOT_MS);
    let problems = f.insight.take_problems();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].store, rivulet_control::StateStore::Insight);
    f.reopen();
    assert_eq!(saved_flows(&f).unwrap(), [1, 1, 1, 1]);
}

#[test]
fn historical_identifiers_survive_without_becoming_domain_evidence() {
    let mut f = Fixture::new();
    let now = FRIDAY + HOUR_MS;
    let ids = ["youtube", "atlas:youtube", "legacy:youtube"];
    for id in ids {
        let mut old = sample(id, "tokyo", 800.0);
        old.key.subject = Subject::Service(Arc::from(id));
        old.failed = Some(0);
        for _ in 0..30 {
            f.record(&old, FRIDAY);
        }
    }
    for at in [now, now + SLOT_MS] {
        for id in ids {
            let mut old = sample(id, "tokyo", 800.0);
            old.key.subject = Subject::Service(Arc::from(id));
            old.failed = Some(0);
            f.record(&old, at);
        }
    }
    let at = now + SLOT_MS + 10;
    f.insight.close(at).unwrap();
    f.reopen();
    f.record(&sample("youtube.com", "tokyo", 30.0), at);
    f.insight.close(at + 1).unwrap();
    f.reopen();
    let rows = f.services(at + 2).rows;
    assert_eq!(rows.len(), 4);
    for row in rows {
        let name = row.key.name.unwrap();
        if name == "youtube.com" {
            assert_eq!(row.key.kind, InsightSubjectKind::Domain);
            assert_eq!(row.domain.as_deref(), Some("youtube.com"));
            assert_eq!((row.counts.flows, row.counts.failed), (1, 0));
            assert_eq!(row.reference_failure_rate, None);
        } else {
            assert!(ids.contains(&name.as_str()));
            assert_eq!(row.key.kind, InsightSubjectKind::Service);
            assert_eq!(row.domain, None);
            assert_eq!((row.counts.flows, row.counts.failed), (2, 2));
            assert_eq!(row.reference_failure_rate, Some(1.0));
        }
    }
    assert_eq!(saved_flows(&f).unwrap(), [30, 1, 1]);
    let refs = reference::read(&f.files()).unwrap();
    assert_eq!(refs.len(), 3);
    assert!(
        refs.keys()
            .all(|k| matches!(k.subject, Subject::Service(_)))
    );
}

#[test]
fn a_catalog_id_and_its_namesake_domain_have_separate_history() {
    let mut f = Fixture::new();
    let now = FRIDAY + HOUR_MS;
    // A GeoSite table named EXAMPLE.COM was stored as the bare, lowercase ID.
    let mut old = sample("example.com", "tokyo", 800.0);
    old.key.subject = Subject::Service("example.com".into());
    old.failed = Some(2);
    let mut domain = sample("example.com", "tokyo", 30.0);
    for _ in 0..200 {
        f.insight.record(&old, FRIDAY);
        f.insight.record(&domain, FRIDAY);
    }
    f.record(&old, now);
    for i in 0..20 {
        domain.failed = (i < 10).then_some(2);
        f.insight.record(&domain, now);
    }
    f.insight.close(now + 1).unwrap();
    f.reopen();

    let history = |service: Option<String>, outbound: Option<&str>| {
        let query = InsightHistoryQuery {
            service,
            outbound: outbound.map(str::to_owned),
            since_ms: Some(now),
            ..Default::default()
        };
        let mut history = f
            .insight
            .history(&query, Some("net".into()), now + 2)
            .unwrap();
        assert_eq!(history.series.len(), 1);
        assert_eq!(history.series[0].points.len(), 1);
        history.series[0].points.pop().unwrap()
    };
    let rows = f.services(now + 2).rows;
    assert_eq!(rows.len(), 2);
    let row = |kind| rows.iter().find(|r| r.key.kind == kind).unwrap();
    let current = row(InsightSubjectKind::Domain);
    assert_eq!(current.key.name.as_deref(), Some("example.com"));
    let past = row(InsightSubjectKind::Service);
    assert_eq!(past.key.name.as_deref(), Some("service:example.com"));
    assert!(past.states.is_empty());
    assert!(
        reference::read(&f.files())
            .unwrap()
            .keys()
            .any(|key| key.subject == old.key.subject)
    );
    let connect_median = |point: &rivulet_control::types::InsightPoint| {
        point
            .stages
            .iter()
            .find(|stage| stage.stage == InsightStage::Connect)
            .and_then(|stage| stage.reference.as_ref()?.median_ms)
            .unwrap()
    };
    for outbound in [None, Some("tokyo")] {
        let point = history(current.key.name.clone(), outbound);
        assert!(connect_median(&point) < 50.0);
        assert_eq!((point.counts.flows, point.counts.failed), (20, 10));
        assert!(point.failure_reference.unwrap().rate < 0.05);
        assert!(point.failing_more);
        let point = history(past.key.name.clone(), outbound);
        assert!(connect_median(&point) > 700.0);
        assert_eq!((point.counts.flows, point.counts.failed), (1, 1));
        assert_eq!(point.failure_reference.unwrap().rate, 1.0);
        assert!(!point.failing_more);
    }
    let all = history(None, Some("tokyo"));
    assert_eq!((all.counts.flows, all.counts.failed), (21, 11));
    assert!((all.failure_reference.unwrap().rate - 0.5).abs() < 0.01);

    // Even a stored ID starting with the reserved prefix has its own selector.
    old.key.subject = Subject::Service("service:example.com".into());
    f.record(&old, now + 2);
    let escaped = "service:service:example.com";
    assert!(
        f.services(now + 2)
            .rows
            .iter()
            .any(|r| r.key.name.as_deref() == Some(escaped))
    );
    assert_eq!(history(Some(escaped.into()), None).counts.flows, 1);
    assert_eq!(history(past.key.name.clone(), None).counts.flows, 1);
}

#[test]
fn a_finished_slot_wins_over_a_stale_checkpoint_after_restart_or_handover() {
    for handover in [false, true] {
        let mut f = Fixture::new();
        let flow = sample("youtube", "tokyo", 40.0);
        f.record(&flow, FRIDAY);
        f.insight.record(&flow, FRIDAY + MINUTE);
        let at = FRIDAY + SLOT_MS;
        let blocked = f.files().join("current.bin.tmp");
        fs::create_dir(&blocked).unwrap();
        assert!(f.insight.close(at).is_err());
        assert!(slot_file(&f).is_file());
        fs::remove_dir(blocked).unwrap();
        if handover {
            assert!(f.insight.attach().is_none());
        } else {
            f.reopen();
        }
        assert_eq!(saved_flows(&f).unwrap(), [2]);
        f.record(&flow, at);
        f.reopen();
        assert_eq!(saved_flows(&f).unwrap(), [2, 1]);
        assert_eq!(f.services(at).rows[0].counts.flows, 3);
    }
}

#[test]
fn a_newer_reference_is_not_silently_reset_on_downgrade() {
    let f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    f.record(&flow, FRIDAY);
    let path = f.files().join(reference::FILE);
    let newer = b"RVIR\xffnewer";
    fs::write(&path, newer).unwrap();
    let at = FRIDAY + HOUR_MS;
    assert!(f.insight.close(at).is_err());
    assert_eq!(fs::read(&path).unwrap(), newer);
    assert_eq!(saved_flows(&f).unwrap(), [1]);
    fs::remove_file(&path).unwrap();
    f.insight.flush(at).unwrap();
    assert_eq!(usual(&f, "youtube").1.flows, u64::from(SCALE));
}

#[test]
fn stale_checkpoint_does_not_merge_a_committed_hour_again() {
    let mut f = Fixture::new();
    let flow = sample("youtube", "tokyo", 40.0);
    f.record(&flow, FRIDAY);
    let at = FRIDAY + HOUR_MS;
    let blocked = f.files().join("current.bin.tmp");
    fs::create_dir(&blocked).unwrap();
    assert!(f.insight.close(at).is_err());
    fs::remove_dir(blocked).unwrap();
    f.reopen();
    f.record(&flow, at);
    assert_eq!(usual(&f, "youtube").1.flows, u64::from(SCALE));
    let mut n = 0;
    hours::read_hours(&f.files(), (FRIDAY / DAY) as i64, &mut |_| {
        n += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(n, 1);
}
