//! Preflight for a single Linux forced-command connection. Does not spawn
//! SSH or turn a local fingerprint into authenticated peer evidence.
use remote_auth::{AuthError, AuthorizedPrincipal, LegacyEnrollmentSource, NodeRoute};

/// Sensitive installation paths and account. Do not log or serialize.
pub struct OpenSshPlan(Vec<String>);

impl OpenSshPlan {
    /// Use only under exclusive configuration stability. A future channel
    /// must also verify the live handshake and recheck authority before I/O.
    pub fn prepare(
        source: &LegacyEnrollmentSource,
        route: &NodeRoute,
        principal: AuthorizedPrincipal,
    ) -> Result<Self, AuthError> {
        let target = source.ssh_target(route, principal)?;
        Ok(Self::from_target(route, &target))
    }

    fn from_target(route: &NodeRoute, target: &remote_auth::LegacySshTarget) -> Self {
        let endpoint = route.endpoint();
        let mut args: Vec<String> = ["-F", "/dev/null", "-T"]
            .into_iter()
            .map(String::from)
            .collect();
        for option in [
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "GlobalKnownHostsFile=none",
            "UpdateHostKeys=no",
            "CheckHostIP=no",
            "VerifyHostKeyDNS=no",
            "IdentitiesOnly=yes",
            "IdentityAgent=none",
            "CertificateFile=none",
            "PreferredAuthentications=publickey",
            "ForwardAgent=no",
            "ProxyCommand=none",
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
            "ControlPath=none",
            "ConnectTimeout=5",
            "ConnectionAttempts=1",
        ] {
            args.push(format!("-o{option}"));
        }
        if endpoint.ssh_port() != 22 {
            args.extend(["-p".into(), endpoint.ssh_port().to_string()]);
        }
        args.extend([
            format!("-oHostKeyAlias={}", endpoint.node().as_str()),
            format!("-oHostKeyAlgorithms={}", target.host_key_algorithms()),
            format!("-oUserKnownHostsFile={}", target.known_hosts()),
            format!("-oIdentityFile={}", target.identity_file()),
            "-l".into(),
            target.user().into(),
            endpoint.address().to_string(),
            "gway-exec-protocol-v1".into(),
        ]);
        Self(args)
    }

    /// Pass as separate arguments to the trusted OpenSSH executable with
    /// a sanitized environment. Never interpolate into a shell string.
    pub fn arguments(&self) -> &[String] {
        &self.0
    }
}

#[cfg(target_os = "linux")]
mod channel;
#[cfg(target_os = "linux")]
pub(crate) use channel::Channel;
#[cfg(target_os = "linux")]
pub use channel::SshCancel;
