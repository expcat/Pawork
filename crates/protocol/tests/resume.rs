//! resume disposition 计算（L1 定向测试）。

use pawork_protocol::GlobalSequence;
use pawork_protocol::{compute_resume_disposition, ResumeDisposition};

#[test]
fn resume_disposition_covers_replay_and_snapshot_boundaries() {
    let cases = [
        (
            "up to date",
            (10, 20, 20),
            ResumeDisposition::UpToDate {
                current_sequence: GlobalSequence(20),
            },
        ),
        (
            "replay within history",
            (10, 20, 15),
            ResumeDisposition::Replay {
                from_sequence: GlobalSequence(16),
                through_sequence: GlobalSequence(20),
            },
        ),
        (
            "replay from earliest",
            (10, 20, 9),
            ResumeDisposition::Replay {
                from_sequence: GlobalSequence(10),
                through_sequence: GlobalSequence(20),
            },
        ),
        (
            "behind retention",
            (10, 20, 8),
            ResumeDisposition::SnapshotRequired {
                earliest_available_sequence: GlobalSequence(10),
            },
        ),
        (
            "client ahead",
            (10, 20, 21),
            ResumeDisposition::SnapshotRequired {
                earliest_available_sequence: GlobalSequence(10),
            },
        ),
        (
            "empty history with client behind",
            (5, 5, 3),
            ResumeDisposition::SnapshotRequired {
                earliest_available_sequence: GlobalSequence(5),
            },
        ),
        (
            "no events",
            (0, 0, 0),
            ResumeDisposition::UpToDate {
                current_sequence: GlobalSequence(0),
            },
        ),
        (
            "history starts at zero",
            (0, 5, 0),
            ResumeDisposition::Replay {
                from_sequence: GlobalSequence(1),
                through_sequence: GlobalSequence(5),
            },
        ),
    ];

    for (name, (earliest, current, last), expected) in cases {
        assert_eq!(
            compute_resume_disposition(
                GlobalSequence(earliest),
                GlobalSequence(current),
                GlobalSequence(last),
            ),
            expected,
            "{name}"
        );
    }
}
