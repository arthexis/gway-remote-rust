use remote_protocol::{
    DeployOperation, DeployReceiptRef, DeployRevision, LocalDeployRequest, ProtocolError,
    RepositoryId, RoutedDeployRequest,
};
use serde_json::{Value, json};

const ID: &str = "1234567890abcdef1234567890abcdef";
const OLD: &str = "00000000000000000000000000000001";
const SHA: &str = "1234567890abcdef1234567890abcdef12345678";

fn frame(operation: &str) -> Value {
    json!({"schema_version":1,"request_id":ID,"operation":operation})
}
fn local(value: &Value) -> Result<LocalDeployRequest, ProtocolError> {
    LocalDeployRequest::decode(&serde_json::to_vec(value).unwrap())
}

#[test]
fn local_and_routed_deliver_the_same_invocation() {
    let mut value = frame("apply");
    value["repository"] = json!("Arthexis/Arthexis");
    value["revision"] = json!(SHA);
    let request = local(&value).unwrap();
    assert!(
        matches!(request.operation(), DeployOperation::Apply { repository, revision: DeployRevision::Exact(_) } if repository.as_str() == "arthexis/arthexis")
    );
    assert_eq!(
        LocalDeployRequest::decode(&request.encode().unwrap()).unwrap(),
        request
    );
    value["node"] = json!("gway-001");
    assert!(local(&value).is_err());
    let routed = RoutedDeployRequest::decode(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(
        RoutedDeployRequest::decode(&routed.encode().unwrap()).unwrap(),
        routed
    );
    assert_eq!(
        routed
            .clone()
            .into_local(&"gway-001".parse().unwrap())
            .unwrap(),
        request
    );
    assert_eq!(
        routed.into_local(&"gway-004".parse().unwrap()),
        Err(ProtocolError::InvalidNodeId)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&request.encode().unwrap())
            .unwrap()
            .get("node"),
        None
    );
}

#[test]
fn main_resolves_locally_and_status_is_only_a_receipt_lookup() {
    let mut value = frame("plan");
    value["repository"] = json!("arthexis/ansibler");
    value["revision"] = json!("main");
    assert!(matches!(
        local(&value).unwrap().operation(),
        DeployOperation::Plan {
            revision: DeployRevision::Main,
            ..
        }
    ));
    let status = local(&frame("status")).unwrap();
    assert!(matches!(status.operation(), DeployOperation::Status));
    let receipt = DeployReceiptRef {
        request_id: ID.parse().unwrap(),
        terminal_sha256: None,
    };
    assert!(receipt.matches(&status));
    let mut bad = frame("status");
    bad["repository"] = json!("arthexis/ansibler");
    assert!(local(&bad).is_err());
}

#[test]
fn recover_and_rollback_require_distinct_explicit_request_and_receipt_ids() {
    for op in ["recover", "rollback"] {
        let mut value = frame(op);
        assert!(local(&value).is_err());
        value["receipt_request_id"] = json!(ID);
        assert!(local(&value).is_err());
        value["receipt_request_id"] = json!(OLD);
        assert!(local(&value).is_ok());
        value["revision"] = json!(SHA);
        assert!(local(&value).is_err());
    }
}

#[test]
fn refuses_arbitrary_paths_refs_tokens_authority_and_duplicate_fields() {
    for repo in [
        "https://github.com/arthexis/ansibler",
        "../ansibler",
        "arthexis/..",
        "x/y/z",
        "x/y.git",
        "-x/y",
        "x/y;id",
        "x/y@main",
    ] {
        assert!(repo.parse::<RepositoryId>().is_err(), "{repo}");
    }
    let mut value = frame("apply");
    value["repository"] = json!("arthexis/ansibler");
    for revision in ["refs/heads/main", "branch", "HEAD~1", "--option"] {
        value["revision"] = json!(revision);
        assert!(local(&value).is_err());
    }
    value["revision"] = json!(SHA);
    for key in [
        "authority_reference",
        "watchtower",
        "operator",
        "token",
        "command",
        "argv",
        "installer",
        "path",
        "environment",
        "force",
        "execution_user",
        "uid",
        "effective_uid",
    ] {
        let mut bad = value.clone();
        bad[key] = json!("x");
        assert!(local(&bad).is_err(), "{key}");
    }
    let raw = format!(
        r#"{{"schema_version":1,"request_id":"{ID}","operation":"status","operation":"apply"}}"#
    );
    assert_eq!(
        LocalDeployRequest::decode(raw.as_bytes()),
        Err(ProtocolError::DuplicateField)
    );
    let mut bad = frame("status");
    bad["schema_version"] = json!(2);
    assert!(local(&bad).is_err());
}
