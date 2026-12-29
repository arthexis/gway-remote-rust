//! Opt-in transport for a distinct enrolled pilot. The gateway authenticates
//! and admits the public call before selecting a transport. This module does
//! not expose a public endpoint or turn a transport failure into Python work.
use crate::{
    AuthenticatedSubmit, ExchangeError, Followup, LegacyChannel, PendingFollowup, PendingSubmit,
    REQUEST_LIMIT, RPC_LIMIT, ReceivedFollowup, StartOutcome,
};
use remote_auth::{
    AuthError, AuthorizedPrincipal, CoreAccess, EnrollmentSnapshot, NodeClass, NodeIntent,
    NodeRoute, resolve_node_route,
};
use remote_ledger::{
    ExecutionBackend, GatewayRouteClaim, LedgerError, RequestBinding, RequestSnapshot,
    WriterSession,
};
use remote_protocol::{
    BudgetRequest, GatewayExecArgs, LegacyOperation, LegacyRequest, NodeId, RequestId,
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
    Python(GatewayExecArgs),
    PythonPrior(RequestId),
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
            .gateway_backend(id, principal, args.node())
            .map_err(ledger)?;
        let selected = self.pilot.as_ref() == Some(args.node());
        if prior == Some(ExecutionBackend::Python) {
            return Ok(Submission::PythonPrior(id));
        }
        if prior.is_none() && !selected {
            return match writer
                .assign_gateway_backend(&args, principal, ExecutionBackend::Python)
                .map_err(ledger)?
            {
                GatewayRouteClaim::New(ExecutionBackend::Python) => Ok(Submission::Python(args)),
                GatewayRouteClaim::Prior(ExecutionBackend::Python) => {
                    Ok(Submission::PythonPrior(id))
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
        match writer
            .assign_gateway_backend(&args, principal, ExecutionBackend::Rust)
            .map_err(ledger)?
        {
            GatewayRouteClaim::New(ExecutionBackend::Rust)
            | GatewayRouteClaim::Prior(ExecutionBackend::Rust) => {}
            _ => return Err(ledger(LedgerError::BindingMismatch)),
        }
        Ok(Submission::Rust(PilotSubmit {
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
            .gateway_backend(id, principal, node)
            .map_err(ledger)?
            != Some(ExecutionBackend::Rust)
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

pub struct PilotSubmit {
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
        self.submit.reserve_then_claim(writer, now, expires)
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
