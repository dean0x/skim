use super::{DEBUG_CYCLE_PATHS_PER_BATCH, build, write_cycle_omission_batches};
use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn cycles_debug_batches_keep_every_quoted_path_and_reason() {
    let count = DEBUG_CYCLE_PATHS_PER_BATCH + 3;
    let names: Vec<_> = (0..count).map(|i| format!("part-{i}.ts")).collect();
    let mut paths: Vec<_> = names.iter().map(Path::new).collect();
    paths[0] = Path::new("with\tspace.ts");
    let unparsed: Vec<_> = (0..count)
        .map(|index| {
            let stamp = build::Stamp { len: 0, digest: 0 };
            let reason = if index % 2 == 0 {
                build::Reason::SpecifierCap
            } else {
                build::Reason::ImportEdgeCap
            };
            (build::FileStamp { index, stamp }, reason)
        })
        .collect();
    let mut lines = Vec::new();
    write_cycle_omission_batches(&unparsed, &paths, |line| lines.push(line.to_owned()));

    let mut pairs = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let (marker, payload) = line.split_once(" unparsed_paths_by_reason=").unwrap();
        let batch: BTreeMap<String, Vec<String>> = serde_json::from_str(payload).unwrap();
        let size = batch.values().map(Vec::len).sum::<usize>();
        assert!(
            (1..=DEBUG_CYCLE_PATHS_PER_BATCH).contains(&size),
            "batch has {size} paths, maximum is {DEBUG_CYCLE_PATHS_PER_BATCH}"
        );
        assert_eq!(
            marker,
            format!("skim graph [debug]: unparsed_paths_batch={}/2", index + 1)
        );
        for (reason, paths) in batch {
            pairs.extend(paths.into_iter().map(|path| (path, reason.clone())));
        }
    }
    assert_eq!(lines.len(), 2);

    let mut expected: Vec<_> = names
        .into_iter()
        .enumerate()
        .map(|(index, path)| {
            let reason = if index % 2 == 0 {
                "specifier_cap"
            } else {
                "import_edge_cap"
            };
            (path, reason.to_owned())
        })
        .collect();
    expected[0].0 = r#""with\tspace.ts""#.to_owned();
    pairs.sort_unstable();
    expected.sort_unstable();
    assert_eq!(pairs, expected);
}
