use std::future::Future;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Local,
    Agent { chat: Option<String> },
    Peer {
        device: Option<String>,
        grant: Option<cielon_proto::SharedPeerGrant>,
    },
}

impl Caller {
    pub fn is_local(&self) -> bool {
        matches!(self, Caller::Local)
    }

    pub fn peer_grant(&self) -> Option<&cielon_proto::SharedPeerGrant> {
        match self {
            Caller::Peer { grant, .. } => grant.as_ref(),
            Caller::Local | Caller::Agent { .. } => None,
        }
    }

    pub fn is_shared_peer(&self) -> bool {
        self.peer_grant().is_some()
    }

    pub fn record(&self) -> Option<serde_json::Value> {
        match self {
            Caller::Local => None,
            Caller::Agent { chat } => Some(serde_json::json!({ "agent": true, "chat": chat })),
            Caller::Peer { device, grant } => Some(serde_json::json!({
                "peer": true,
                "device": device,
                "grant": grant,
            })),
        }
    }
}

tokio::task_local! {
    static CALLER: Caller;
}

pub fn caller() -> Caller {
    CALLER.try_with(Clone::clone).unwrap_or(Caller::Local)
}

pub async fn with_caller<F: Future>(caller: Caller, f: F) -> F::Output {
    CALLER.scope(caller, f).await
}
