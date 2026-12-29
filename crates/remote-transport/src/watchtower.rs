//! Opt-in transport for a distinct enrolled pilot. The gateway authenticates
//! and admits the public call before selecting a transport. This module does
//! not expose a public endpoint or turn a transport failure into Python work.
use crate::{
    AuthenticatedSubmit, ExchangeError, Followup, LegacyChannel, PendingFollowup, PendingSubmit,
    REQUEST_LIMIT, RPC_LIMIT, ReceivedFollowup, StartOutcome,
};
use remote_auth::{
    AuthError, AuthorizedPrincipal, CoreAccess, EnrollmentSnapshot, NodeClass, NodeIntent,
    NodeRoute, PrincipalId, resolve_node_route,
};
use remote_ledger::{
    ExecutionBackend, GatewayOwnership, GatewayRouteClaim, GatewaySendPermit, LedgerError,
    PythonOwnership, RequestBinding, RequestSnapshot, WriterSession,
};
use remote_protocol::{
    BudgetRequest, GatewayExecArgs, LegacyOperation, LegacyRequest, NodeId, NodeObservation,
    NodeReply, RequestId,
};
use std::time::Instant;

/// Protected gateway configuration. This ID must be distinct from an ID
/// served by the Python dispatcher. Keep its route reserved during drain.
#[derive(Default)]
pub struct ExecutionRoutes {
    pilot: Option<NodeId>,
    admit_pilot: bool,
}

pub enum Submission {
    Python(PythonSubmit),
    PythonPrior(PythonRecovery),
    Rust(PilotSubmit),
}

#[derive(Debug, PartialEq, Eq)]
pub enum RouteError {
    Authority(AuthError),
    Exchange(ExchangeError),
}

impl ExecutionRoutes {
    pub fn with_pilot(node: NodeId) -> Self {
        Self {
            pilot: Some(node),
            admit_pilot: true,
        }
    }

    /// Stop new pilot submissions while retaining the dedicated result and
    /// cancel route. The gateway keeps the configured ID throughout drain.
    pub fn close_pilot_admission(&mut self) {
        self.admit_pilot = false;
    }

    /// Called after the existing gateway's authentication and admission.
    /// A failed Rust decision stays on the Rust path and is reported upstream.
    pub fn submit(
        &self,
        enrollment: &impl EnrollmentSnapshot,
        principal: AuthorizedPrincipal,
        writer: &mut WriterSession,
        args: GatewayExecArgs,
        now: i64,
    ) -> Result<Submission, RouteError> {
        if principal.access() != CoreAccess::Execute {
            return Err(RouteError::Authority(AuthError::ScopeDenied));
        }
        let id = args.request_id();
        let prior = writer
            .gateway_ownership(id, principal, args.node())
            .map_err(ledger)?;
        let selected = self.pilot.as_ref() == Some(args.node());
        if let Some(GatewayOwnership::Python(origin)) = prior {
            return Ok(Submission::PythonPrior(PythonRecovery::new(
                id,
                args.node(),
                principal,
                origin,
            )));
        }
        if prior.is_none() && !selected {
            return match writer
                .claim_gateway_dispatch(&args, principal, ExecutionBackend::Python)
                .map_err(ledger)?
            {
                (GatewayRouteClaim::New(ExecutionBackend::Python), Some(permit)) => {
                    Ok(Submission::Python(PythonSubmit {
                        args,
                        _permit: permit,
                    }))
                }
                (GatewayRouteClaim::Prior(GatewayOwnership::Python(origin)), None) => {
                    Ok(Submission::PythonPrior(PythonRecovery::new(
                        id,
                        args.node(),
                        principal,
                        origin,
                    )))
                }
                _ => Err(ledger(LedgerError::BindingMismatch)),
            };
        }
        if !selected || !self.admit_pilot {
            return Err(RouteError::Authority(AuthError::NodeRouteDenied));
        }
        if args.budget() != BudgetRequest::Legacy || args.require_legacy_compatible().is_err() {
            return Err(RouteError::Exchange(ExchangeError::Unsupported));
        }
        let route = pilot_route(enrollment, principal, args.node(), now)?;
        let frame = LegacyRequest::new(
            args.node().clone(),
            args.request_id(),
            LegacyOperation::Submit {
                command: args.command().clone(),
            },
        )
        .encode()
        .map_err(|_| RouteError::Exchange(ExchangeError::Unsupported))?;
        if frame.len() > REQUEST_LIMIT {
            return Err(RouteError::Exchange(ExchangeError::Unsupported));
        }
        let permit = match writer
            .claim_gateway_dispatch(&args, principal, ExecutionBackend::Rust)
            .map_err(ledger)?
        {
            (
                GatewayRouteClaim::New(ExecutionBackend::Rust)
                | GatewayRouteClaim::Prior(GatewayOwnership::Rust),
                Some(permit),
            ) => permit,
            _ => return Err(ledger(LedgerError::BindingMismatch)),
        };
        Ok(Submission::Rust(PilotSubmit {
            permit,
            route,
            args,
            writer_id: writer.ledger_id(),
        }))
    }

    /// Use for a Rust-owned ID. The gateway preserves that ownership after
    /// disabling pilot admission and never sends the ID to Python.
    pub fn followup(
        &self,
        enrollment: &impl EnrollmentSnapshot,
        principal: AuthorizedPrincipal,
        writer: &WriterSession,
        id: RequestId,
        operation: Followup,
        now: i64,
    ) -> Result<PilotFollowup, RouteError> {
        let node = self
            .pilot
            .as_ref()
            .ok_or(RouteError::Authority(AuthError::NodeRouteDenied))?;
        let route = pilot_route(enrollment, principal, node, now)?;
        if writer
            .gateway_ownership(id, principal, node)
            .map_err(ledger)?
            != Some(GatewayOwnership::Rust)
        {
            return Err(RouteError::Authority(AuthError::RequestOwnershipMismatch));
        }
        let pending = PendingFollowup::load(writer, id, operation).map_err(RouteError::Exchange)?;
        let owner = pending.prior.binding().owner();
        if owner.node() != node
            || owner.principal() != route.principal()
            || owner.host_key() != route.endpoint().host_key()
            || owner.kind() != remote_auth::RequestKind::OrdinaryExecution
        {
            return Err(RouteError::Authority(AuthError::RequestOwnershipMismatch));
        }
        Ok(PilotFollowup { route, pending })
    }
}

/// The original Python result authority. This interface can read a receipt
/// but cannot submit or cancel work. Return None for a missing receipt even
/// after a durable routing assignment. A reply must come from the original
/// authority for the supplied principal, node and request.
pub trait PythonReceiptAuthority {
    fn result(
        &self,
        principal: AuthorizedPrincipal,
        node: &NodeId,
        id: RequestId,
    ) -> Result<Option<NodeReply>, ExchangeError>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum PythonObservation {
    Uncertain,
    Observed(NodeReply),
}

/// Ownership survives even when no dispatch occurred or no observation was
/// committed. This handle exposes only the original receipt lookup.
#[derive(Debug, PartialEq, Eq)]
pub struct PythonRecovery {
    id: RequestId,
    node: NodeId,
    owner: PrincipalId,
    origin: PythonOwnership,
}

impl PythonRecovery {
    fn new(
        id: RequestId,
        node: &NodeId,
        principal: AuthorizedPrincipal,
        origin: PythonOwnership,
    ) -> Self {
        Self {
            id,
            node: node.clone(),
            owner: principal.id(),
            origin,
        }
    }

    /// Direct result lookup after restart. The caller needs neither the
    /// original command nor the current pilot selector.
    pub fn load(
        writer: &WriterSession,
        principal: AuthorizedPrincipal,
        node: &NodeId,
        id: RequestId,
    ) -> Result<Self, RouteError> {
        if principal.access() != CoreAccess::Execute {
            return Err(RouteError::Authority(AuthError::ScopeDenied));
        }
        match writer
            .gateway_ownership(id, principal, node)
            .map_err(ledger)?
        {
            Some(GatewayOwnership::Python(origin)) => Ok(Self::new(id, node, principal, origin)),
            Some(GatewayOwnership::Rust) => {
                Err(RouteError::Authority(AuthError::RequestOwnershipMismatch))
            }
            None => Err(ledger(LedgerError::UnknownRequest)),
        }
    }

    pub const fn ownership(&self) -> PythonOwnership {
        self.origin
    }

    pub const fn request_id(&self) -> RequestId {
        self.id
    }

    pub fn reconcile(
        &self,
        principal: AuthorizedPrincipal,
        authority: &impl PythonReceiptAuthority,
    ) -> Result<PythonObservation, RouteError> {
        if principal.access() != CoreAccess::Execute {
            return Err(RouteError::Authority(AuthError::ScopeDenied));
        }
        if principal.id() != self.owner {
            return Err(RouteError::Authority(AuthError::RequestOwnershipMismatch));
        }
        match authority.result(principal, &self.node, self.id) {
            Ok(Some(reply))
                if reply.identity().request_id() == self.id
                    && reply.identity().node() == &self.node
                    && matches!(reply.observation(), NodeObservation::Result(_)) =>
            {
                Ok(PythonObservation::Observed(reply))
            }
            Ok(Some(_)) => Err(RouteError::Exchange(ExchangeError::Uncertain)),
            Ok(None) | Err(ExchangeError::Uncertain) => Ok(PythonObservation::Uncertain),
            Err(error) => Err(RouteError::Exchange(error)),
        }
    }
}

fn ledger(error: LedgerError) -> RouteError {
    match error {
        LedgerError::BindingMismatch => RouteError::Authority(AuthError::RequestOwnershipMismatch),
        _ => RouteError::Exchange(ExchangeError::Ledger(error)),
    }
}

fn pilot_route(
    enrollment: &impl EnrollmentSnapshot,
    principal: AuthorizedPrincipal,
    node: &NodeId,
    now: i64,
) -> Result<NodeRoute, RouteError> {
    let route = resolve_node_route(
        enrollment,
        principal,
        node,
        NodeIntent::OrdinaryExecution,
        now,
    )
    .map_err(RouteError::Authority)?;
    if route.class() != NodeClass::Managed || route.endpoint().ssh_port() < 1024 {
        return Err(RouteError::Authority(AuthError::NodeRouteDenied));
    }
    Ok(route)
}

/// One-shot handoff to the trusted synchronous Python adapter.
pub struct PythonSubmit {
    args: GatewayExecArgs,
    _permit: GatewaySendPermit,
}

impl PythonSubmit {
    pub fn dispatch<T>(self, send: impl FnOnce(GatewayExecArgs) -> T) -> T {
        send(self.args)
    }
}

pub struct PilotSubmit {
    permit: GatewaySendPermit,
    route: NodeRoute,
    args: GatewayExecArgs,
    writer_id: RequestId,
}

impl PilotSubmit {
    pub fn authenticate<C: LegacyChannel>(
        self,
        mut channel: C,
        deadline: Instant,
    ) -> Result<AuthenticatedPilotSubmit<C>, ExchangeError> {
        let now = Instant::now();
        let deadline = deadline.min(now + RPC_LIMIT);
        if deadline <= now {
            return Err(ExchangeError::DeadlineBeforeSend);
        }
        let call = channel.authenticate(deadline).map_err(|_| {
            if Instant::now() >= deadline {
                ExchangeError::DeadlineBeforeSend
            } else {
                ExchangeError::Peer
            }
        })?;
        if call.route() != &self.route {
            return Err(ExchangeError::Peer);
        }
        let binding = RequestBinding::authenticated_execution(&call, &self.args, None)
            .map_err(ExchangeError::Ledger)?;
        let submit = PendingSubmit::new(binding)?.authenticated(channel, call, deadline)?;
        Ok(AuthenticatedPilotSubmit {
            permit: self.permit,
            submit,
            writer_id: self.writer_id,
        })
    }

    #[cfg(target_os = "linux")]
    pub fn authenticate_openssh<'a>(
        self,
        current: &'a mut impl FnMut(
            Instant,
        ) -> std::io::Result<(
            remote_auth::LegacyEnrollmentSource,
            AuthorizedPrincipal,
        )>,
        cancel: crate::SshCancel,
        deadline: Instant,
    ) -> Result<AuthenticatedPilotSubmit<impl LegacyChannel + 'a>, ExchangeError> {
        let channel =
            crate::openssh::Channel::for_route(self.route.clone(), current, cancel, deadline);
        self.authenticate(channel, deadline)
    }
}

pub struct AuthenticatedPilotSubmit<C> {
    permit: GatewaySendPermit,
    submit: AuthenticatedSubmit<C>,
    writer_id: RequestId,
}

impl<C: LegacyChannel> AuthenticatedPilotSubmit<C> {
    pub fn reserve_then_claim(
        self,
        writer: &mut WriterSession,
        now: i64,
        expires: i64,
    ) -> Result<StartOutcome<C>, ExchangeError> {
        if writer.ledger_id() != self.writer_id {
            return Err(ExchangeError::Ledger(LedgerError::WrongLedger));
        }
        let mut outcome = self.submit.reserve_then_claim(writer, now, expires)?;
        if let StartOutcome::Claimed(sender) = &mut outcome {
            sender.gateway_permit = Some(self.permit);
        }
        Ok(outcome)
    }
}

pub struct PilotFollowup {
    route: NodeRoute,
    pending: PendingFollowup,
}

impl PilotFollowup {
    pub fn exchange(
        self,
        channel: impl LegacyChannel,
        deadline: Instant,
    ) -> Result<PilotObservation, ExchangeError> {
        self.pending
            .exchange_on_route(channel, deadline, Some(&self.route))
            .map(PilotObservation)
    }

    #[cfg(target_os = "linux")]
    pub fn exchange_openssh(
        self,
        current: impl FnMut(
            Instant,
        ) -> std::io::Result<(
            remote_auth::LegacyEnrollmentSource,
            AuthorizedPrincipal,
        )>,
        cancel: crate::SshCancel,
        deadline: Instant,
    ) -> Result<PilotObservation, ExchangeError> {
        self.pending
            .exchange_openssh(self.route, current, cancel, deadline)
            .map(PilotObservation)
    }
}

pub struct PilotObservation(ReceivedFollowup);

impl PilotObservation {
    /// Expose the durable receipt only. Output delivery has a separate
    /// privacy and cursor contract and stays disabled for this adapter.
    pub fn reconcile(
        self,
        writer: &mut WriterSession,
        now: i64,
    ) -> Result<RequestSnapshot, LedgerError> {
        self.0.reconcile(writer, now).map(|(snapshot, _)| snapshot)
    }
}
