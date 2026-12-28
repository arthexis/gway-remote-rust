use remote_protocol::{CommitSha, LegacyOperation, LegacyRequest, NodeId, Sha256Digest};

fn main() {
    let node: NodeId = "gway-999".parse().unwrap();
    let commit = CommitSha::from_bytes([0; 20]);
    let digest = Sha256Digest::from_bytes([0; 32]);
    let _ = LegacyRequest::new(node.clone(), commit, LegacyOperation::Cancel);
    let _ = LegacyRequest::new(node, digest, LegacyOperation::Cancel);
}
