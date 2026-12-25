use serde_json::{json, Value as V};
pub fn examples() -> [V; 3] {
    // Send the original virtual payloads through a test-only adapter. The report
    // has no generation or snapshot IDs. Never fabricate these for a real server.
    let mut pages = [
        include_str!("snapshot-1.json"),
        include_str!("snapshot-2.json"),
        include_str!("delta.json"),
    ]
    .map(|s| serde_json::from_str::<V>(s).unwrap());
    for p in &mut pages {
        p["epoch_id"] = json!("test-epoch");
        if p["mode"] == "snapshot" {
            p["snapshot_id"] = json!("test-snapshot");
        }
    }
    pages
}
