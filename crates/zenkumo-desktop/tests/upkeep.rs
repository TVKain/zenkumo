//! Scrub and Repair from the app, against a real Instance.

mod common;

use common::instance;
use zenkumo_core::Progress;
use zenkumo_desktop::upkeep::{Upkeep, how_far, run};
use zenkumo_instance::UpkeepJob;

#[test]
fn a_scrub_says_what_it_checked_and_is_the_last_scrub_after() {
    let instance = instance(true);
    instance.add_account("a", None);
    let client = instance.client();

    let said = run(&client, Upkeep::Scrub).unwrap();

    assert!(said.contains("checked"), "{said}");
    assert!(client.status().unwrap().last_scrub.is_some());
}

#[test]
fn a_repair_says_what_it_did() {
    let instance = instance(true);
    instance.add_account("a", None);
    let said = run(&instance.client(), Upkeep::Repair).unwrap();
    assert!(said.contains("Replica"), "{said}");
}

#[test]
fn how_far_a_job_has_got_counts_what_it_works_through() {
    let at = |job, done, of| {
        how_far(&zenkumo_instance::Upkeep {
            job,
            progress: Progress { done, of },
        })
    };

    assert_eq!(
        at(UpkeepJob::Scrub, 1240, 8000),
        ("1,240 of 8,000 Chunks checked · 15%".to_owned(), 15.5)
    );
    assert_eq!(at(UpkeepJob::Repair, 0, 3).0, "0 of 3 Chunks checked · 0%");
    let drain = UpkeepJob::Drain {
        account: "a".into(),
    };
    assert_eq!(at(drain.clone(), 1, 1).0, "1 of 1 Replica moved · 100%");
    assert_eq!(
        at(drain, 0, 0),
        ("0 of 0 Replicas moved · 100%".to_owned(), 100.)
    );
    let purge = UpkeepJob::Purge {
        account: "a".into(),
    };
    assert_eq!(
        at(purge.clone(), 1200, 0),
        ("Purging a: 1,200 blobs deleted".to_owned(), 0.)
    );
    assert_eq!(at(purge, 1, 0).0, "Purging a: 1 blob deleted");
}

#[test]
fn an_idle_instance_runs_no_upkeep() {
    let instance = instance(true);
    let client = instance.client();
    // A new drive has never been Scrubbed, so the Instance Scrubs it as
    // soon as it starts; once that is done it is idle, and stays so.
    let started = std::time::Instant::now();
    let status = loop {
        let status = client.status().unwrap();
        if (status.last_scrub.is_some() && status.upkeep.is_none())
            || started.elapsed() > std::time::Duration::from_secs(30)
        {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(
        status.last_scrub.is_some(),
        "the first Scrub never finished"
    );
    assert_eq!(status.upkeep, None);
}
