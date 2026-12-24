use std::collections::{HashSet, VecDeque};

use serde_json::json;

use super::{SourceRpcJob, is_async_source_method, prune_stale_queued, search_generation};

fn job(request_id: u64, method: &str, generation: Option<u64>) -> SourceRpcJob {
    SourceRpcJob {
        request_id,
        method: method.to_string(),
        params: json!({}),
        generation,
        local_we_ids: HashSet::new(),
    }
}

#[test]
fn classifies_async_source_methods_and_generations() {
    assert!(is_async_source_method(wall_proto::rpc::WALLHAVEN_SEARCH));
    assert!(is_async_source_method(wall_proto::rpc::WALLHAVEN_COLLECTIONS));
    assert!(is_async_source_method(wall_proto::rpc::STEAM_SEARCH));
    assert!(is_async_source_method(wall_proto::rpc::SOURCE_LIST));
    assert!(is_async_source_method(wall_proto::rpc::SOURCE_DETAILS));
    assert!(!is_async_source_method(wall_proto::rpc::WALL_APPLY));

    assert_eq!(search_generation(wall_proto::rpc::SOURCE_LIST, &json!({"generation": 5})), Some(5));
    assert_eq!(search_generation(wall_proto::rpc::SOURCE_LIST, &json!({"generation": 0})), None);
    assert_eq!(
        search_generation(wall_proto::rpc::SOURCE_DETAILS, &json!({"generation": 5})),
        None
    );
}

#[test]
fn prunes_only_older_search_generations() {
    let mut queue = VecDeque::from([
        job(1, wall_proto::rpc::SOURCE_LIST, Some(2)),
        job(2, wall_proto::rpc::SOURCE_DETAILS, None),
        job(3, wall_proto::rpc::WALLHAVEN_SEARCH, Some(4)),
        job(4, wall_proto::rpc::SOURCE_LIST, Some(4)),
    ]);

    let dropped = prune_stale_queued(&mut queue, 4);
    assert_eq!(dropped, vec![1]);
    let remaining: Vec<u64> = queue.iter().map(|entry| entry.request_id).collect();
    assert_eq!(remaining, vec![2, 3, 4]);
}
