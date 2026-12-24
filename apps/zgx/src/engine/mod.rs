pub mod descriptor;
pub mod lists;
pub mod manager;
pub mod rpc;

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    task::{Poll, Waker},
    time::{Duration, Instant},
};

use serde_json::{Value as Json, json};
use zgx_desktop::{TaskSpawner, WindowContext};

use manager::{Config, SECONDARY_IDLE_EXIT_SECS, Spawner};
use rpc::{DialError, Rpc};

const CONNECT_WAIT: Duration = Duration::from_secs(20);
const SWITCH_WAIT: Duration = Duration::from_secs(15);

type Listener = Rc<dyn Fn(&Rpc)>;

pub async fn local_device(rpc: &Rpc) -> Option<String> {
    ask_until_answered(
        || rpc.call("LocalDevice", json!({})),
        || rpc.is_closed(),
        |wait| Box::pin(zgx::timer::sleep(wait)),
    )
    .await
}

async fn ask_until_answered<A, AF>(
    ask: A,
    closed: impl Fn() -> bool,
    sleep: impl Fn(Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>,
) -> Option<String>
where
    A: Fn() -> AF,
    AF: std::future::Future<Output = Result<Json, String>>,
{
    let mut wait = Duration::from_millis(250);
    loop {
        if closed() {
            return None;
        }
        if let Ok(answer) = ask().await
            && let Some(id) = answer["deviceId"].as_str()
        {
            return Some(id.to_owned());
        }
        sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(5));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OrgTarget {
    org_id: String,
    user_id: String,
    profile_root: PathBuf,
    port: u16,
    token_file: PathBuf,
}

#[must_use = "commit_org_switch must be called to apply a prepared org switch"]
pub struct PreparedOrgSwitch {
    switch_id: u64,
    org_id: String,
    user_id: String,
    profile_root: PathBuf,
    port: u16,
    token_file: PathBuf,
    rpc: Option<Rpc>,
    reused_active: bool,
}

impl Drop for PreparedOrgSwitch {
    fn drop(&mut self) {
        if !self.reused_active
            && let Some(rpc) = self.rpc.take()
        {
            rpc.close();
        }
    }
}

#[must_use = "commit_local_switch must be called to apply a prepared local switch"]
pub struct PreparedLocalSwitch {
    switch_id: u64,
    rpc: Option<Rpc>,
    reused_active: bool,
}

impl Drop for PreparedLocalSwitch {
    fn drop(&mut self) {
        if !self.reused_active
            && let Some(rpc) = self.rpc.take()
        {
            rpc.close();
        }
    }
}

struct CandidateRpc(Option<Rpc>);

impl CandidateRpc {
    fn take(&mut self) -> Option<Rpc> {
        self.0.take()
    }
}

impl Drop for CandidateRpc {
    fn drop(&mut self) {
        if let Some(rpc) = self.0.take() {
            rpc.close();
        }
    }
}

async fn call_while_pumping(rpc: &Rpc, method: &str, params: Json, timeout: Duration) -> Result<Json, String> {
    let mut call = Box::pin(rpc.call_with_timeout(method, params, timeout));
    let mut pump = Box::pin(rpc.pump());
    std::future::poll_fn(|cx| {
        if let Poll::Ready(res) = call.as_mut().poll(cx) {
            return Poll::Ready(res);
        }
        if let Poll::Ready(reason) = pump.as_mut().poll(cx) {
            if let Poll::Ready(res) = call.as_mut().poll(cx) {
                return Poll::Ready(res);
            }
            return Poll::Ready(Err(reason));
        }
        call.as_mut().poll(cx)
    })
    .await
}

pub struct Engine {
    config: Result<Config, manager::Refusal>,
    rpc: RefCell<Option<Rpc>>,
    scope: RefCell<Option<String>>,
    target: RefCell<Option<OrgTarget>>,
    observed_org: RefCell<Option<String>>,
    target_gen: Cell<u64>,
    conn_gen: Rc<Cell<u64>>,
    signed_in: Cell<bool>,
    restarting: Rc<Cell<bool>>,
    listeners: RefCell<Vec<Listener>>,
    answered: Cell<bool>,
    down_since: Cell<Instant>,
    unreachable_listeners: RefCell<Vec<Rc<dyn Fn()>>>,
    tasks: RefCell<Option<TaskSpawner>>,
    #[cfg(test)]
    test_tasks_enabled: Cell<bool>,
    #[cfg(test)]
    test_pending: RefCell<std::collections::VecDeque<std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>>>,
    #[cfg(test)]
    test_data_dir: RefCell<Option<PathBuf>>,
    supervising: Cell<bool>,
    supervisor_seq: Cell<u64>,
    supervisor_waker: RefCell<Option<Waker>>,
    spawner: RefCell<Spawner>,
}

thread_local! {
    static ENGINE: Rc<Engine> = Rc::new(Engine::new());
}

pub fn data_dir() -> Option<std::path::PathBuf> {
    get().data_dir()
}

pub fn get() -> Rc<Engine> {
    ENGINE.with(Rc::clone)
}

pub fn install(cx: &mut WindowContext) {
    let engine = get();
    *engine.tasks.borrow_mut() = Some(cx.tasks.clone());
    if !engine.supervising.get() {
        engine.supervising.set(true);
        cx.tasks.spawn(engine.clone().supervise());
    }
}

pub fn start_ahead() {
    let engine = get();
    if let Ok(config) = &engine.config
        && !descriptor::primary_profile_held(&config.data_dir, config.port)
    {
        engine.spawner.borrow_mut().start_if_due(config);
    }
}

struct Supervising(Rc<Engine>);

impl Drop for Supervising {
    fn drop(&mut self) {
        self.0.supervising.set(false);
        self.0.rpc.borrow_mut().take();
        self.0.down_since.set(Instant::now());
    }
}

impl Engine {
    fn new() -> Self {
        let account = crate::auth::endpoint();
        let config = Config::from_env(&account.edge, &account.client, account.port);
        match &config {
            Ok(config) => eprintln!("zeron-zgx: engine: {}", config.describe()),
            Err(why) => eprintln!("zeron-zgx: engine: refused ({why}); nothing that needs it works"),
        }
        Self {
            config,
            rpc: RefCell::default(),
            scope: RefCell::default(),
            target: RefCell::default(),
            observed_org: RefCell::default(),
            target_gen: Cell::new(0),
            conn_gen: Rc::new(Cell::new(0)),
            signed_in: Cell::new(false),
            restarting: Rc::new(Cell::new(false)),
            listeners: RefCell::default(),
            answered: Cell::new(false),
            down_since: Cell::new(Instant::now()),
            unreachable_listeners: RefCell::default(),
            tasks: RefCell::default(),
            #[cfg(test)]
            test_tasks_enabled: Cell::new(false),
            #[cfg(test)]
            test_pending: RefCell::default(),
            #[cfg(test)]
            test_data_dir: RefCell::default(),
            supervising: Cell::new(false),
            supervisor_seq: Cell::new(0),
            supervisor_waker: RefCell::default(),
            spawner: RefCell::new(Spawner::new()),
        }
    }

    #[cfg(test)]
    fn test_engine(config: Config) -> Self {
        Self {
            config: Ok(config),
            rpc: RefCell::default(),
            scope: RefCell::default(),
            target: RefCell::default(),
            observed_org: RefCell::default(),
            target_gen: Cell::new(0),
            conn_gen: Rc::new(Cell::new(0)),
            signed_in: Cell::new(true),
            restarting: Rc::new(Cell::new(false)),
            listeners: RefCell::default(),
            answered: Cell::new(false),
            down_since: Cell::new(Instant::now()),
            unreachable_listeners: RefCell::default(),
            tasks: RefCell::default(),
            #[cfg(test)]
            test_tasks_enabled: Cell::new(false),
            #[cfg(test)]
            test_pending: RefCell::default(),
            #[cfg(test)]
            test_data_dir: RefCell::default(),
            supervising: Cell::new(false),
            supervisor_seq: Cell::new(0),
            supervisor_waker: RefCell::default(),
            spawner: RefCell::new(Spawner::new()),
        }
    }

    pub fn started_engine(&self) -> bool {
        self.spawner.borrow().starting()
    }

    pub fn active_org(&self) -> Option<String> {
        self.target
            .borrow()
            .as_ref()
            .map(|t| t.org_id.clone())
            .or_else(|| self.observed_org.borrow().clone())
    }

    pub fn set_observed_org(&self, org_id: Option<String>) {
        *self.observed_org.borrow_mut() = org_id;
    }

    pub fn ipc_endpoint(&self) -> Option<(u16, std::path::PathBuf)> {
        let config = self.config.as_ref().ok()?;
        let port = self
            .target
            .borrow()
            .as_ref()
            .map_or(config.port, |t| t.port);
        Some((port, config.data_dir.clone()))
    }

    pub fn ipc_token_file(&self) -> Option<PathBuf> {
        self.target.borrow().as_ref().map(|t| t.token_file.clone())
    }

    pub fn ipc_target(&self) -> Option<(u16, PathBuf, Option<PathBuf>)> {
        let (port, data_dir) = self.ipc_endpoint()?;
        Some((port, data_dir, self.ipc_token_file()))
    }

    pub fn config(&self) -> Option<&Config> {
        self.config.as_ref().ok()
    }

    pub async fn stop(&self) -> Result<(), String> {
        let Some(rpc) = self.rpc.borrow().clone() else {
            return Err("offline".into());
        };
        match rpc.call("StopEngine", json!({})).await {
            Ok(_) => Ok(()),
            Err(error) if error == "closed" => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn current(&self) -> Option<Rpc> {
        self.rpc.borrow().clone()
    }

    pub fn data_dir(&self) -> Option<std::path::PathBuf> {
        #[cfg(test)]
        if let Some(dir) = self.test_data_dir.borrow().clone() {
            return Some(dir);
        }
        self.config.as_ref().ok().map(|c| c.data_dir.clone())
    }

    fn has_tasks(&self) -> bool {
        if self.tasks.borrow().is_some() {
            return true;
        }
        #[cfg(test)]
        if self.test_tasks_enabled.get() {
            return true;
        }
        false
    }

    pub fn spawn(&self, work: impl std::future::Future<Output = ()> + 'static) {
        if let Some(tasks) = &*self.tasks.borrow() {
            tasks.spawn(work);
            return;
        }
        #[cfg(test)]
        if self.test_tasks_enabled.get() {
            self.test_pending.borrow_mut().push_back(Box::pin(work));
        }
    }

    #[cfg(test)]
    pub(crate) fn enable_test_tasks(&self) {
        self.test_tasks_enabled.set(true);
    }

    #[cfg(test)]
    pub(crate) fn drain_test_tasks(&self, exec: &RefCell<zgx::task::LocalExecutor>) {
        loop {
            let next = self.test_pending.borrow_mut().pop_front();
            let Some(task) = next else { break };
            exec.borrow_mut().spawn(task);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_data_dir(&self, dir: Option<PathBuf>) {
        *self.test_data_dir.borrow_mut() = dir;
    }

    #[cfg(test)]
    pub(crate) fn with_test_rpc(self: &Rc<Self>, rpc: Rpc) {
        self.attach_rpc(rpc);
    }

    #[cfg(test)]
    pub(crate) fn reset_for_test(&self) {
        self.target_gen.set(self.target_gen.get().wrapping_add(1));
        self.conn_gen.set(self.conn_gen.get().wrapping_add(1));
        if let Some(old) = self.rpc.borrow_mut().take() {
            old.close();
        }
        self.scope.borrow_mut().take();
        self.target.borrow_mut().take();
        self.observed_org.borrow_mut().take();
        self.signed_in.set(false);
        self.restarting.set(false);
        self.listeners.borrow_mut().clear();
        self.unreachable_listeners.borrow_mut().clear();
        self.answered.set(false);
        self.supervising.set(false);
        self.supervisor_waker.borrow_mut().take();
        self.test_tasks_enabled.set(false);
        self.test_pending.borrow_mut().clear();
        self.test_data_dir.borrow_mut().take();
    }

    #[cfg(test)]
    pub(crate) fn set_test_org_target(
        &self,
        org_id: &str,
        user_id: &str,
        profile_root: PathBuf,
        port: u16,
        token_file: PathBuf,
    ) {
        *self.target.borrow_mut() = Some(OrgTarget {
            org_id: org_id.to_owned(),
            user_id: user_id.to_owned(),
            profile_root,
            port,
            token_file,
        });
        *self.observed_org.borrow_mut() = Some(org_id.to_owned());
    }

    #[cfg(test)]
    pub(crate) fn set_test_scope(&self, scope: Option<String>) {
        *self.scope.borrow_mut() = scope;
    }

    #[cfg(test)]
    pub(crate) fn is_restarting(&self) -> bool {
        self.restarting.get()
    }

    #[cfg(test)]
    pub(crate) fn has_target(&self) -> bool {
        self.target.borrow().is_some()
    }

    #[cfg(test)]
    pub(crate) fn test_conn_gen(&self) -> u64 {
        self.conn_gen.get()
    }

    #[cfg(test)]
    pub(crate) fn test_target_gen(&self) -> u64 {
        self.target_gen.get()
    }

    pub fn on_connect(&self, listener: impl Fn(&Rpc) + 'static) {
        let listener: Listener = Rc::new(listener);
        self.listeners.borrow_mut().push(listener.clone());
        let current = self.rpc.borrow().clone();
        if let Some(rpc) = current {
            listener(&rpc);
        }
    }

    pub fn on_unreachable(&self, listener: impl Fn() + 'static) {
        self.unreachable_listeners.borrow_mut().push(Rc::new(listener));
    }

    pub fn unreachable(&self) -> bool {
        says_unreachable(self.config.is_err(), self.answered.get(), self.can_start(), self.down_since.get().elapsed())
    }

    pub fn can_start(&self) -> bool {
        self.config.as_ref().is_ok_and(|config| config.startable().is_some())
    }

    pub async fn connection(&self, wait: Duration) -> Option<Rpc> {
        let until = Instant::now() + wait;
        loop {
            if let Some(rpc) = self.rpc.borrow().clone().filter(|rpc| !rpc.is_closed()) {
                return Some(rpc);
            }
            if self.config.is_err() || Instant::now() >= until {
                return None;
            }
            zgx::timer::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn connection_for_call(&self) -> Option<Rpc> {
        let until = Instant::now() + CONNECT_WAIT;
        loop {
            if let Some(rpc) = self.rpc.borrow().clone().filter(|rpc| !rpc.is_closed()) {
                return Some(rpc);
            }
            let waiting = keeps_waiting(self.answered.get(), self.can_start());
            if self.config.is_err() || (!waiting && Instant::now() >= until) {
                return None;
            }
            zgx::timer::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn call(&self, method: &str, params: Json) -> Result<Json, String> {
        let Some(rpc) = self.connection_for_call().await else {
            return Err("offline".into());
        };
        rpc.call(method, params).await
    }

    pub async fn call_soon(&self, method: &str, params: Json) -> Result<Json, String> {
        let Some(rpc) = self.connection(CONNECT_WAIT).await else {
            return Err("offline".into());
        };
        rpc.call(method, params).await
    }

    pub fn session(&self, signed_in: bool) {
        self.signed_in.set(signed_in);
        self.follow_session();
    }

    pub fn keeps_chats_local(&self) -> bool {
        self.data_dir().is_some_and(|dir| cielon_proto::keeps_chats_local(&dir))
    }

    pub fn keep_chats_local(&self, on: bool) -> Result<(), String> {
        let dir = self.data_dir().ok_or("offline")?;
        cielon_proto::set_keep_chats_local(&dir, on).map_err(|error| error.to_string())?;
        if on && self.target.borrow().is_some() {
            // Leaving a secondary org daemon: drop only the client socket so the org
            // daemon keeps running until its idle exit, and reconnect primary local.
            *self.target.borrow_mut() = None;
            self.target_gen.set(self.target_gen.get().wrapping_add(1));
            self.conn_gen.set(self.conn_gen.get().wrapping_add(1));
            if let Some(old) = self.rpc.borrow_mut().take() {
                old.close();
            }
            self.scope.borrow_mut().take();
            self.wake_supervisor();
            return Ok(());
        }
        self.follow_session();
        Ok(())
    }

    fn wake_supervisor(&self) {
        self.supervisor_seq.set(self.supervisor_seq.get().wrapping_add(1));
        if let Some(waker) = self.supervisor_waker.borrow_mut().take() {
            waker.wake();
        }
    }

    async fn sleep_or_wake(&self, wait: Duration) {
        let seen = self.supervisor_seq.get();
        let mut timer = Box::pin(zgx::timer::sleep(wait));
        std::future::poll_fn(|cx| {
            if self.supervisor_seq.get() != seen {
                return Poll::Ready(());
            }
            *self.supervisor_waker.borrow_mut() = Some(cx.waker().clone());
            timer.as_mut().poll(cx)
        })
        .await;
    }

    fn attach_rpc(self: &Rc<Self>, rpc: Rpc) {
        let same_rpc = self.rpc.borrow().as_ref().is_some_and(|old| old.same(&rpc));
        let my_gen = if same_rpc {
            self.conn_gen.get()
        } else {
            let next = self.conn_gen.get().wrapping_add(1);
            self.conn_gen.set(next);
            next
        };
        self.answered.set(true);
        eprintln!("zeron-zgx: engine: connected");
        if !same_rpc {
            let old = self.rpc.borrow_mut().replace(rpc.clone());
            if let Some(old) = old {
                old.close();
            }
        }
        self.scope.borrow_mut().take();
        self.restarting.set(false);
        let (me, info) = (self.clone(), rpc.clone());
        self.spawn(async move {
            if let Ok(answer) = info.call("EngineInfo", json!({})).await
                && me.conn_gen.get() == my_gen
            {
                *me.scope.borrow_mut() = answer["workspaceScope"].as_str().map(Into::into);
                me.follow_session();
            }
        });
        if !same_rpc {
            let (me, pump_rpc) = (self.clone(), rpc.clone());
            self.spawn(async move {
                let reason = pump_rpc.pump().await;
                if me.conn_gen.get() == my_gen {
                    me.rpc.borrow_mut().take();
                    me.down_since.set(Instant::now());
                    eprintln!("zeron-zgx: engine: connection ended ({reason})");
                    me.wake_supervisor();
                }
            });
        }
        let listeners = self.listeners.borrow().clone();
        for listener in listeners {
            listener(&rpc);
        }
        self.wake_supervisor();
    }

    async fn validate_select_org(&self, rpc: &Rpc, org_id: &str, already_attached: bool) -> Result<(), String> {
        let params = json!({ "organizationId": org_id });
        if already_attached && self.has_tasks() {
            rpc.call_with_timeout("SelectOrg", params, SWITCH_WAIT).await?;
        } else {
            call_while_pumping(rpc, "SelectOrg", params, SWITCH_WAIT).await?;
        }
        Ok(())
    }

    /// Connect to or spawn the detached engine daemon for `(org_id, user_id)` and validate
    /// `SelectOrg` on the candidate connection before mutating engine state or notifying listeners.
    pub async fn prepare_org_switch(
        self: &Rc<Self>,
        org_id: &str,
        user_id: &str,
    ) -> Result<PreparedOrgSwitch, String> {
        if !descriptor::valid_profile_id(org_id) || !descriptor::valid_profile_id(user_id) {
            return Err("invalid".into());
        }
        let config = self.config.as_ref().map_err(|_| "offline".to_string())?.clone();
        let profile_root = descriptor::synced_profile_root(&config.data_dir, org_id, user_id);

        if self.active_org().as_deref() == Some(org_id)
            && self.target.borrow().as_ref().is_some_and(|t| t.org_id == org_id && t.user_id == user_id)
            && let Some(current) = self.rpc.borrow().clone().filter(|r| !r.is_closed())
        {
            let target = self.target.borrow().clone().expect("checked target");
            let switch_id = self.target_gen.get();
            self.validate_select_org(&current, org_id, true).await?;
            if self.target_gen.get() != switch_id {
                return Err("cancelled".into());
            }
            return Ok(PreparedOrgSwitch {
                switch_id,
                org_id: org_id.to_string(),
                user_id: user_id.to_string(),
                profile_root: target.profile_root,
                port: target.port,
                token_file: target.token_file,
                rpc: None,
                reused_active: true,
            });
        }

        let switch_id = self.target_gen.get().wrapping_add(1);
        self.target_gen.set(switch_id);

        let (rpc, port, token_file, reused_active) = self
            .connect_or_spawn_org(&config, &profile_root, org_id, switch_id)
            .await?;

        let mut candidate = if reused_active {
            CandidateRpc(None)
        } else {
            CandidateRpc(Some(rpc.clone()))
        };

        if self.target_gen.get() != switch_id {
            return Err("cancelled".into());
        }

        if !reused_active {
            self.validate_select_org(&rpc, org_id, false).await?;
        }

        if self.target_gen.get() != switch_id {
            return Err("cancelled".into());
        }

        Ok(PreparedOrgSwitch {
            switch_id,
            org_id: org_id.to_string(),
            user_id: user_id.to_string(),
            profile_root,
            port,
            token_file,
            rpc: if reused_active { Some(rpc) } else { candidate.take() },
            reused_active,
        })
    }

    /// Atomically commit a previously prepared org switch and attach its RPC connection.
    pub fn commit_org_switch(self: &Rc<Self>, mut prepared: PreparedOrgSwitch) -> Result<(), String> {
        if prepared.switch_id != self.target_gen.get() {
            return Err("cancelled".into());
        }
        let rpc = prepared.rpc.take();
        *self.target.borrow_mut() = Some(OrgTarget {
            org_id: prepared.org_id.clone(),
            user_id: prepared.user_id.clone(),
            profile_root: prepared.profile_root.clone(),
            port: prepared.port,
            token_file: prepared.token_file.clone(),
        });
        *self.observed_org.borrow_mut() = Some(prepared.org_id.clone());
        if let Some(rpc) = rpc {
            self.attach_rpc(rpc);
        }
        Ok(())
    }

    /// Connect to or spawn the detached engine daemon for `(org_id, user_id)` and
    /// retarget all ZGX subscriptions to it without stopping sibling org daemons.
    pub async fn switch_org(self: &Rc<Self>, org_id: &str, user_id: &str) -> Result<(), String> {
        let prepared = self.prepare_org_switch(org_id, user_id).await?;
        self.commit_org_switch(prepared)
    }

    /// Connect to or spawn the primary Personal (Local) daemon without mutating engine
    /// state or notifying listeners until `commit_local_switch` is called.
    pub async fn prepare_local_switch(self: &Rc<Self>) -> Result<PreparedLocalSwitch, String> {
        let config = self.config.as_ref().map_err(|_| "offline".to_string())?.clone();
        let local_root = descriptor::local_profile_root(&config.data_dir);

        if self.target.borrow().is_none()
            && self.scope.borrow().as_deref() == Some("local")
            && self.rpc.borrow().as_ref().is_some_and(|r| !r.is_closed())
        {
            return Ok(PreparedLocalSwitch {
                switch_id: self.target_gen.get(),
                rpc: None,
                reused_active: true,
            });
        }

        let switch_id = self.target_gen.get().wrapping_add(1);
        self.target_gen.set(switch_id);

        let connect_local = || async {
            if let Some((rpc, _, _)) = try_connect_profile(&config, &local_root).await {
                return Some(rpc);
            }
            let tok = rpc::read_token(&config.data_dir);
            rpc::connect(config.port, tok).await.ok()
        };

        let rpc = if let Some(rpc) = connect_local().await {
            rpc
        } else {
            if !descriptor::profile_held(&local_root)
                && !descriptor::primary_profile_held(&config.data_dir, config.port)
            {
                manager::spawn_local(&config)?;
            }
            let deadline = Instant::now() + SWITCH_WAIT;
            loop {
                if self.target_gen.get() != switch_id {
                    return Err("cancelled".into());
                }
                if let Some(rpc) = connect_local().await {
                    break rpc;
                }
                if Instant::now() >= deadline {
                    return Err("timed out".into());
                }
                zgx::timer::sleep(Duration::from_millis(100)).await;
            }
        };

        let mut candidate = CandidateRpc(Some(rpc));

        if self.target_gen.get() != switch_id {
            return Err("cancelled".into());
        }

        Ok(PreparedLocalSwitch {
            switch_id,
            rpc: candidate.take(),
            reused_active: false,
        })
    }

    /// Atomically commit a previously prepared local switch and attach its RPC connection.
    pub fn commit_local_switch(self: &Rc<Self>, mut prepared: PreparedLocalSwitch) -> Result<(), String> {
        if prepared.switch_id != self.target_gen.get() {
            return Err("cancelled".into());
        }
        let rpc = prepared.rpc.take();
        *self.target.borrow_mut() = None;
        *self.observed_org.borrow_mut() = None;
        self.signed_in.set(false);
        if let Some(rpc) = rpc {
            self.attach_rpc(rpc);
        }
        Ok(())
    }

    /// Connect to or spawn the primary Personal (Local) daemon without stopping running
    /// per-team daemons, retargeting all ZGX subscriptions back to Local.
    pub async fn switch_local(self: &Rc<Self>) -> Result<(), String> {
        let prepared = self.prepare_local_switch().await?;
        self.commit_local_switch(prepared)
    }

    async fn connect_or_spawn_org(
        &self,
        config: &Config,
        profile_root: &Path,
        org_id: &str,
        switch_id: u64,
    ) -> Result<(Rpc, u16, PathBuf, bool), String> {
        if let Some((rpc, port, token_file)) = try_connect_profile(config, profile_root).await {
            return Ok((rpc, port, token_file, false));
        }

        if !descriptor::profile_held(profile_root) {
            if cielon_launch::data_dir_held(&config.data_dir) {
                // Pre-merge fallback: a legacy single daemon still holds data_dir/engine.lock
                // without per-profile engine.json, so switch active org on it instead of
                // spawning a conflicting legacy lock holder.
                if let Some(current) = self.rpc.borrow().clone().filter(|r| !r.is_closed()) {
                    self.validate_select_org(&current, org_id, true).await?;
                    return Ok((current, config.port, config.data_dir.join("ipc-token"), true));
                }
            } else {
                manager::spawn_org(config, org_id, SECONDARY_IDLE_EXIT_SECS)?;
                self.spawner.borrow_mut().record_org_spawn(org_id);
            }
        }

        let deadline = Instant::now() + SWITCH_WAIT;
        loop {
            if self.target_gen.get() != switch_id {
                return Err("cancelled".into());
            }
            if let Some((rpc, port, token_file)) = try_connect_profile(config, profile_root).await {
                return Ok((rpc, port, token_file, false));
            }
            if Instant::now() >= deadline {
                return Err("timed out".into());
            }
            zgx::timer::sleep(Duration::from_millis(100)).await;
        }
    }

    fn follow_session(&self) {
        if !self.signed_in.get() {
            *self.observed_org.borrow_mut() = None;
            if self.target.borrow().is_some() {
                *self.target.borrow_mut() = None;
                self.target_gen.set(self.target_gen.get().wrapping_add(1));
                self.conn_gen.set(self.conn_gen.get().wrapping_add(1));
                if let Some(old) = self.rpc.borrow_mut().take() {
                    old.close();
                }
                self.scope.borrow_mut().take();
                self.restarting.set(false);
                self.wake_supervisor();
                return;
            }
        }
        let scope = self.scope.borrow().clone();
        let keep_local = self.keeps_chats_local();
        if self.restarting.get() || !manager::needs_restart(scope.as_deref(), self.signed_in.get(), keep_local) {
            return;
        }
        if !self.has_tasks() {
            return;
        }
        let Some(rpc) = self.rpc.borrow().clone() else {
            return;
        };
        self.restarting.set(true);
        if keep_local {
            eprintln!("zeron-zgx: engine: chats kept on this device; starting it again on the local workspace");
        } else {
            eprintln!("zeron-zgx: engine: signed in on a local workspace; starting it again to sync");
        }
        let restarting = self.restarting.clone();
        let conn_gen = self.conn_gen.clone();
        let my_gen = conn_gen.get();
        self.spawn(async move {
            stop_engine_for_restart(&rpc, &restarting, &conn_gen, my_gen).await;
        });
    }

    async fn supervise(self: Rc<Self>) {
        let _supervising = Supervising(self.clone());
        let Ok(config) = &self.config else {
            return;
        };
        let mut delay = Duration::from_millis(250);
        let mut said = None::<String>;
        let mut said_unreachable = false;
        let mut refused = None::<Option<String>>;
        loop {
            if self.rpc.borrow().is_some() {
                delay = Duration::from_millis(250);
                said = None;
                said_unreachable = false;
                refused = None;
                self.sleep_or_wake(Duration::from_secs(60)).await;
                continue;
            }
            let target_gen = self.target_gen.get();
            let target = self.target.borrow().clone();
            let (port, token_path, token) = match &target {
                Some(t) => {
                    if let Some(desc) = descriptor::read_descriptor(&t.profile_root)
                        && desc.port > 0
                    {
                        let file = descriptor::token_file_for(&desc, &t.profile_root);
                        let tok = rpc::read_token_or_file(&config.data_dir, Some(&file));
                        if let Some(slot) = &mut *self.target.borrow_mut()
                            && slot.org_id == t.org_id
                        {
                            slot.port = desc.port;
                            slot.token_file = file.clone();
                        }
                        (desc.port, file, tok)
                    } else {
                        let tok = rpc::read_token_or_file(&config.data_dir, Some(&t.token_file));
                        (t.port, t.token_file.clone(), tok)
                    }
                }
                None => (
                    config.port,
                    config.data_dir.join("ipc-token"),
                    rpc::read_token(&config.data_dir),
                ),
            };
            let stale = refused.as_ref() == Some(&token);
            let mut refused_now = false;
            match &target {
                Some(t) => {
                    self.spawner.borrow_mut().start_org_if_due(
                        config,
                        &t.org_id,
                        &t.profile_root,
                        SECONDARY_IDLE_EXIT_SECS,
                    );
                }
                None => {
                    if !descriptor::primary_profile_held(&config.data_dir, config.port) {
                        self.spawner.borrow_mut().start_if_due(config);
                    }
                }
            }
            match rpc::connect(port, token.clone()).await {
                Ok(rpc) => {
                    if self.target_gen.get() != target_gen || self.rpc.borrow().is_some() {
                        rpc.close();
                        continue;
                    }
                    delay = Duration::from_millis(250);
                    said = None;
                    said_unreachable = false;
                    refused = None;
                    self.attach_rpc(rpc);
                    continue;
                }
                Err(_) if self.target_gen.get() != target_gen || self.rpc.borrow().is_some() => {
                    continue;
                }
                Err(DialError::Refused) => {
                    refused = None;
                    match &target {
                        None => {
                            let mut spawner = self.spawner.borrow_mut();
                            if spawner.start_if_due(config) || spawner.held() || spawner.starting() {
                                delay = Duration::from_millis(100);
                            }
                        }
                        Some(t) => {
                            let mut spawner = self.spawner.borrow_mut();
                            if spawner.start_org_if_due(
                                config,
                                &t.org_id,
                                &t.profile_root,
                                SECONDARY_IDLE_EXIT_SECS,
                            ) || descriptor::profile_held(&t.profile_root)
                                || spawner.starting_org(&t.org_id)
                            {
                                delay = Duration::from_millis(100);
                            }
                        }
                    }
                }
                Err(DialError::Unauthorized) => {
                    if stale && said.as_deref() != Some(STALE_TOKEN) {
                        eprintln!(
                            "zeron-zgx: engine: {STALE_TOKEN} ({}): trying it again less often",
                            token_path.display()
                        );
                        said = Some(STALE_TOKEN.to_string());
                    }
                    refused = Some(token);
                    refused_now = true;
                }
                Err(DialError::Other(error)) => {
                    refused = None;
                    if said.as_deref() != Some(&error) {
                        eprintln!("zeron-zgx: engine: can't connect: {error}");
                        said = Some(error);
                    }
                }
            }
            if !said_unreachable && self.rpc.borrow().is_none() && self.unreachable() {
                said_unreachable = true;
                let listeners = self.unreachable_listeners.borrow().clone();
                for listener in listeners {
                    listener();
                }
            }
            let waited = Instant::now();
            loop {
                let seq = self.supervisor_seq.get();
                self.sleep_or_wake(delay.min(TOKEN_LOOK)).await;
                let current_tok = match &*self.target.borrow() {
                    Some(t) => rpc::read_token_or_file(&config.data_dir, Some(&t.token_file)),
                    None => rpc::read_token(&config.data_dir),
                };
                let changed = refused.as_ref().is_some_and(|was| *was != current_tok);
                if self.supervisor_seq.get() != seq || changed || waited.elapsed() >= delay {
                    break;
                }
            }
            delay = next_delay(delay, stale && refused_now);
        }
    }
}

async fn stop_engine_for_restart(
    rpc: &Rpc,
    restarting: &Cell<bool>,
    conn_gen: &Cell<u64>,
    my_gen: u64,
) {
    if let Err(error) = rpc.call("StopEngine", json!({})).await
        && error != "closed"
    {
        eprintln!("zeron-zgx: engine: didn't stop: {error}");
        if conn_gen.get() == my_gen {
            restarting.set(false);
        }
    }
}

async fn try_connect_profile(config: &Config, profile_root: &Path) -> Option<(Rpc, u16, PathBuf)> {
    let desc = descriptor::read_descriptor(profile_root)?;
    if desc.port == 0 || !descriptor::profile_held(profile_root) {
        return None;
    }
    let token_file = descriptor::token_file_for(&desc, profile_root);
    let token = rpc::read_token_or_file(&config.data_dir, Some(&token_file));
    let rpc = rpc::connect(desc.port, token).await.ok()?;
    Some((rpc, desc.port, token_file))
}

const STALE_TOKEN: &str = "the engine refuses this window's token";
const TOKEN_LOOK: Duration = Duration::from_secs(3);
const STALE_TOKEN_WAIT: Duration = Duration::from_secs(60);

fn next_delay(delay: Duration, stale_token: bool) -> Duration {
    (delay * 2).min(if stale_token { STALE_TOKEN_WAIT } else { Duration::from_secs(3) })
}

fn keeps_waiting(answered: bool, startable: bool) -> bool {
    !answered && startable
}

fn says_unreachable(refused: bool, answered: bool, startable: bool, down_for: Duration) -> bool {
    refused || (!keeps_waiting(answered, startable) && down_for >= CONNECT_WAIT)
}

pub fn outcome(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if error == "offline" || error == "closed" || lower.contains("unreachable") {
        "offline"
    } else if lower.contains("signed out") || lower.contains("signed-in") || lower.contains("sign in") {
        "signed_out"
    } else {
        "failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(3600);

    fn run<T>(future: impl std::future::Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(out) = future.as_mut().poll(&mut cx) {
                return out;
            }
        }
    }

    #[test]
    fn this_device_is_asked_for_until_the_engine_answers() {
        let asks = Cell::new(0);
        let waits = RefCell::new(Vec::new());
        let here = run(ask_until_answered(
            || {
                asks.set(asks.get() + 1);
                let answer = match asks.get() {
                    1 => Err("closed".to_owned()),
                    2 => Ok(json!({})),
                    3 => Err("timed out".to_owned()),
                    _ => Ok(json!({ "deviceId": "mac" })),
                };
                std::future::ready(answer)
            },
            || false,
            |wait| {
                waits.borrow_mut().push(wait);
                Box::pin(std::future::ready(()))
            },
        ));
        assert_eq!(here.as_deref(), Some("mac"));
        assert_eq!(asks.get(), 4);
        assert_eq!(
            *waits.borrow(),
            [250, 500, 1000].map(Duration::from_millis).to_vec()
        );

        let closed = run(ask_until_answered(
            || std::future::ready(Err("closed".to_owned())),
            || true,
            |_| Box::pin(std::future::ready(())),
        ));
        assert_eq!(closed, None);
    }

    #[test]
    fn a_token_refused_again_is_dialled_less_often() {
        let dials_in_ten_minutes = |stale: bool| {
            let (mut delay, mut at, mut dials) = (Duration::from_millis(250), Duration::ZERO, 0);
            while at < Duration::from_secs(600) {
                dials += 1;
                at += delay;
                delay = next_delay(delay, stale);
            }
            dials
        };
        assert!(dials_in_ten_minutes(false) >= 195, "an engine starting is retried as before");
        assert!(dials_in_ten_minutes(true) <= 20, "{} dials", dials_in_ten_minutes(true));
        assert_eq!(next_delay(Duration::from_secs(3), false), Duration::from_secs(3));
        assert_eq!(next_delay(Duration::from_secs(40), true), STALE_TOKEN_WAIT);
    }

    #[test]
    fn a_launch_keeps_waiting_for_an_engine_it_can_start() {
        assert!(keeps_waiting(false, true));
        assert!(!says_unreachable(false, false, true, LONG));
    }

    #[test]
    fn nothing_waits_for_an_engine_that_can_t_come() {
        assert!(!keeps_waiting(false, false));
        assert!(!says_unreachable(false, false, false, Duration::ZERO));
        assert!(says_unreachable(false, false, false, CONNECT_WAIT));
        assert!(says_unreachable(true, false, true, Duration::ZERO));
    }

    #[test]
    fn losing_an_engine_that_answered_is_said_after_a_while() {
        assert!(!keeps_waiting(true, true));
        assert!(!says_unreachable(false, true, true, Duration::from_secs(1)));
        assert!(says_unreachable(false, true, true, CONNECT_WAIT));
    }

    fn mock_ws_daemon(expected_token: String, stop_seen: std::sync::Arc<std::sync::atomic::AtomicBool>) -> u16 {
        mock_ws_daemon_with_select_org_err(expected_token, stop_seen, None)
    }

    fn mock_ws_daemon_with_select_org_err(
        expected_token: String,
        stop_seen: std::sync::Arc<std::sync::atomic::AtomicBool>,
        select_org_err: Option<&'static str>,
    ) -> u16 {
        use std::sync::atomic::Ordering;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let expected = expected_token.clone();
                let stop_seen = stop_seen.clone();
                std::thread::spawn(move || {
                    let mut got_auth = None::<String>;
                    let Ok(mut socket) = tungstenite::accept_hdr(stream, |req: &tungstenite::handshake::server::Request, resp| {
                        got_auth = req
                            .headers()
                            .get(tungstenite::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        if got_auth.as_deref() != Some(format!("Bearer {expected}").as_str()) {
                            return Err(tungstenite::http::Response::builder().status(401).body(None).unwrap());
                        }
                        Ok(resp)
                    }) else {
                        return;
                    };
                    while let Ok(msg) = socket.read() {
                        if let tungstenite::Message::Text(text) = msg {
                            let req: Json = serde_json::from_str(&text).unwrap_or_default();
                            let method = req["method"].as_str().unwrap_or_default();
                            if method == "StopEngine" {
                                stop_seen.store(true, Ordering::Release);
                            }
                            let reply = if method == "SelectOrg"
                                && let Some(err) = select_org_err
                            {
                                json!({ "id": req["id"], "err": err }).to_string()
                            } else {
                                json!({ "id": req["id"], "ok": { "workspaceScope": "synced" } }).to_string()
                            };
                            let _ = socket.send(tungstenite::Message::text(reply));
                        } else if matches!(msg, tungstenite::Message::Close(_)) {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    #[test]
    fn failed_select_org_preserves_previous_org_target_and_never_fires_on_connect() {
        use std::fs::File;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let stop_a = Arc::new(AtomicBool::new(false));
        let stop_b = Arc::new(AtomicBool::new(false));
        let port_a = mock_ws_daemon("tok-a".into(), stop_a.clone());
        let port_b = mock_ws_daemon_with_select_org_err(
            "tok-b".into(),
            stop_b.clone(),
            Some("could not switch organization"),
        );

        let write_profile = |org_id: &str, user_id: &str, port: u16, token: &str| {
            let root = descriptor::synced_profile_root(&data_dir, org_id, user_id);
            std::fs::create_dir_all(&root).unwrap();
            let lock = File::options().create(true).read(true).write(true).open(root.join("engine.lock")).unwrap();
            lock.try_lock().unwrap();
            let token_file = root.join("ipc-token");
            std::fs::write(&token_file, token).unwrap();
            let desc = descriptor::EngineDescriptor {
                pid: 2000 + u32::from(port % 100),
                port,
                build_id: None,
                org_id: Some(org_id.into()),
                user_id: Some(user_id.into()),
                scope: "synced".into(),
                ipc_token_file: token_file,
                started_at_ms: 1_700_000_000_000,
            };
            std::fs::write(descriptor::descriptor_path(&root), serde_json::to_string(&desc).unwrap()).unwrap();
            lock
        };

        let _lock_a = write_profile("org_a", "user_1", port_a, "tok-a");
        let _lock_b = write_profile("org_b", "user_1", port_b, "tok-b");

        let config = Config::test_config(port_a, &data_dir);
        let engine = Rc::new(Engine::test_engine(config));
        let connected = Rc::new(Cell::new(0usize));
        let seen = connected.clone();
        engine.on_connect(move |_| seen.set(seen.get() + 1));

        run(engine.switch_org("org_a", "user_1")).expect("switch to org_a");
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));
        assert_eq!(connected.get(), 1);
        let prev_rpc = engine.current().expect("active rpc for org_a");

        // Attempt to prepare org_b whose SelectOrg rejects: must fail, preserve org_a,
        // keep org_a's RPC open, and never fire on_connect.
        let err = match run(engine.prepare_org_switch("org_b", "user_1")) {
            Ok(_) => panic!("SelectOrg error must fail prepare_org_switch"),
            Err(err) => err,
        };
        assert!(err.contains("could not switch"), "unexpected err: {err}");
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));
        assert_eq!(engine.ipc_endpoint().map(|(p, _)| p), Some(port_a));
        assert_eq!(
            engine.ipc_token_file(),
            Some(descriptor::synced_profile_root(&data_dir, "org_a", "user_1").join("ipc-token"))
        );
        assert_eq!(connected.get(), 1);
        assert!(!prev_rpc.is_closed(), "previous org RPC must stay open");
        assert!(engine.current().is_some_and(|r| r.same(&prev_rpc)));
        assert!(!stop_a.load(Ordering::Acquire));
        assert!(!stop_b.load(Ordering::Acquire));
    }

    #[test]
    fn switch_org_targets_profile_descriptor_and_never_stops_previous_daemon() {
        use std::fs::File;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let stop_a = Arc::new(AtomicBool::new(false));
        let stop_b = Arc::new(AtomicBool::new(false));
        let port_a = mock_ws_daemon("tok-a".into(), stop_a.clone());
        let port_b = mock_ws_daemon("tok-b".into(), stop_b.clone());

        let write_profile = |org_id: &str, user_id: &str, port: u16, token: &str| {
            let root = descriptor::synced_profile_root(&data_dir, org_id, user_id);
            std::fs::create_dir_all(&root).unwrap();
            let lock = File::options().create(true).read(true).write(true).open(root.join("engine.lock")).unwrap();
            lock.try_lock().unwrap();
            let token_file = root.join("ipc-token");
            std::fs::write(&token_file, token).unwrap();
            let desc = descriptor::EngineDescriptor {
                pid: 1000 + u32::from(port % 100),
                port,
                build_id: None,
                org_id: Some(org_id.into()),
                user_id: Some(user_id.into()),
                scope: "synced".into(),
                ipc_token_file: token_file,
                started_at_ms: 1_700_000_000_000,
            };
            std::fs::write(descriptor::descriptor_path(&root), serde_json::to_string(&desc).unwrap()).unwrap();
            lock
        };

        let _lock_a = write_profile("org_a", "user_1", port_a, "tok-a");
        let _lock_b = write_profile("org_b", "user_1", port_b, "tok-b");

        let config = Config::test_config(port_a, &data_dir);
        let engine = Rc::new(Engine::test_engine(config));
        let connected = Rc::new(Cell::new(0usize));
        let seen = connected.clone();
        engine.on_connect(move |_| seen.set(seen.get() + 1));

        // Connect Org A
        run(engine.switch_org("org_a", "user_1")).expect("switch to org_a");
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));
        assert_eq!(engine.ipc_endpoint().map(|(p, _)| p), Some(port_a));
        assert_eq!(
            engine.ipc_token_file(),
            Some(descriptor::synced_profile_root(&data_dir, "org_a", "user_1").join("ipc-token"))
        );
        assert_eq!(connected.get(), 1);

        // Switch to Org B: must dial port_b + tok-b and NEVER call StopEngine on Org A
        run(engine.switch_org("org_b", "user_1")).expect("switch to org_b");
        assert_eq!(engine.active_org().as_deref(), Some("org_b"));
        assert_eq!(engine.ipc_endpoint().map(|(p, _)| p), Some(port_b));
        assert_eq!(
            engine.ipc_token_file(),
            Some(descriptor::synced_profile_root(&data_dir, "org_b", "user_1").join("ipc-token"))
        );
        assert_eq!(connected.get(), 2);
        assert!(!stop_a.load(Ordering::Acquire), "previous org daemon must never be stopped");
        assert!(!stop_b.load(Ordering::Acquire));

        // Switching back to Org A still works cleanly
        run(engine.switch_org("org_a", "user_1")).expect("switch back to org_a");
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));
        assert_eq!(connected.get(), 3);
        assert!(!stop_b.load(Ordering::Acquire));

        // Invalid path traversal IDs are rejected
        assert_eq!(run(engine.switch_org("../evil", "user_1")), Err("invalid".into()));
    }

    #[test]
    fn sign_out_closes_org_rpc_and_bumps_generations() {
        use std::fs::File;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let stop_a = Arc::new(AtomicBool::new(false));
        let port_a = mock_ws_daemon("tok-a".into(), stop_a);

        let root = descriptor::synced_profile_root(&data_dir, "org_a", "user_1");
        std::fs::create_dir_all(&root).unwrap();
        let lock = File::options().create(true).read(true).write(true).open(root.join("engine.lock")).unwrap();
        lock.try_lock().unwrap();
        let token_file = root.join("ipc-token");
        std::fs::write(&token_file, "tok-a").unwrap();
        let desc = descriptor::EngineDescriptor {
            pid: 3001,
            port: port_a,
            build_id: None,
            org_id: Some("org_a".into()),
            user_id: Some("user_1".into()),
            scope: "synced".into(),
            ipc_token_file: token_file,
            started_at_ms: 1_700_000_000_000,
        };
        std::fs::write(descriptor::descriptor_path(&root), serde_json::to_string(&desc).unwrap()).unwrap();

        let config = Config::test_config(port_a, &data_dir);
        let engine = Rc::new(Engine::test_engine(config));
        run(engine.switch_org("org_a", "user_1")).expect("switch to org_a");
        let org_rpc = engine.current().expect("connected to org daemon");
        assert!(!org_rpc.is_closed());
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));

        let target_gen_before = engine.target_gen.get();
        let conn_gen_before = engine.conn_gen.get();
        let seq_before = engine.supervisor_seq.get();

        // Sign out while attached to the org daemon: must close the org socket,
        // clear target/observed_org/scope, bump both generations, and wake supervisor.
        engine.session(false);

        assert!(org_rpc.is_closed(), "sign-out must close the previous org daemon socket");
        assert!(engine.current().is_none(), "sign-out must detach self.rpc");
        assert!(engine.target.borrow().is_none(), "sign-out must clear org target");
        assert!(engine.active_org().is_none(), "sign-out must clear active_org");
        assert!(engine.scope.borrow().is_none(), "sign-out must clear scope");
        assert_eq!(engine.target_gen.get(), target_gen_before.wrapping_add(1));
        assert_eq!(engine.conn_gen.get(), conn_gen_before.wrapping_add(1));
        assert!(engine.supervisor_seq.get() > seq_before, "sign-out must wake supervisor");
    }

    #[test]
    fn stop_engine_non_closed_error_clears_restarting_flag() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let Ok(mut socket) = tungstenite::accept(stream) else { return };
                    while let Ok(msg) = socket.read() {
                        if let tungstenite::Message::Text(text) = msg {
                            let req: Json = serde_json::from_str(&text).unwrap_or_default();
                            if req["method"].as_str() == Some("StopEngine") {
                                let reply = json!({ "id": req["id"], "err": "busy" }).to_string();
                                let _ = socket.send(tungstenite::Message::text(reply));
                            }
                        } else if matches!(msg, tungstenite::Message::Close(_)) {
                            break;
                        }
                    }
                });
            }
        });

        let rpc = run(rpc::connect(port, None)).expect("connect to mock daemon");
        let restarting = Cell::new(true);
        let conn_gen = Cell::new(7);

        // Non-"closed" StopEngine error must clear `restarting` for the matching generation.
        run(async {
            let mut work = std::pin::pin!(stop_engine_for_restart(&rpc, &restarting, &conn_gen, 7));
            let mut pump = std::pin::pin!(rpc.pump());
            std::future::poll_fn(|cx| {
                if work.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(());
                }
                let _ = pump.as_mut().poll(cx);
                work.as_mut().poll(cx)
            })
            .await;
        });
        assert!(!restarting.get(), "non-'closed' StopEngine error must clear restarting so transitions never wedge");

        // Stale generation error must NOT clear a newer generation's restarting flag.
        restarting.set(true);
        conn_gen.set(8);
        run(async {
            let mut work = std::pin::pin!(stop_engine_for_restart(&rpc, &restarting, &conn_gen, 7));
            let mut pump = std::pin::pin!(rpc.pump());
            std::future::poll_fn(|cx| {
                if work.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(());
                }
                let _ = pump.as_mut().poll(cx);
                work.as_mut().poll(cx)
            })
            .await;
        });
        assert!(restarting.get(), "stale conn_gen StopEngine error must not clobber newer restarting flag");

        // "closed" error means the engine is already stopping/gone, so restarting remains set until reconnect.
        rpc.close();
        restarting.set(true);
        run(stop_engine_for_restart(&rpc, &restarting, &conn_gen, 8));
        assert!(restarting.get(), "'closed' StopEngine error keeps restarting until attach_rpc resets it");
    }

    #[test]
    fn supervise_discards_stale_connect_after_target_gen_changes() {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc};

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(data_dir.join("ipc-token"), "tok-local").unwrap();

        // Gated mock daemon for the initial (soon-to-be-stale) target: accepts TCP,
        // notifies the test, waits for release before completing WS handshake, and
        // records when the client closes the stale socket.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stale_port = listener.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let stale_closed = Arc::new(AtomicBool::new(false));
        let stale_closed_srv = stale_closed.clone();
        std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else { return };
            let _ = accepted_tx.send(());
            let _ = release_rx.recv();
            let Ok(mut socket) = tungstenite::accept(stream) else { return };
            let _ = socket.get_mut().set_read_timeout(Some(Duration::from_secs(2)));
            loop {
                match socket.read() {
                    Ok(tungstenite::Message::Close(_)) | Err(_) => {
                        stale_closed_srv.store(true, Ordering::Release);
                        break;
                    }
                    Ok(_) => {}
                }
            }
        });

        // Fresh target daemon (org_b) that becomes active while supervise() is mid-connect.
        let stop_b = Arc::new(AtomicBool::new(false));
        let port_b = mock_ws_daemon("tok-b".into(), stop_b);
        let root_b = descriptor::synced_profile_root(&data_dir, "org_b", "user_1");
        std::fs::create_dir_all(&root_b).unwrap();
        let lock_b = std::fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .open(root_b.join("engine.lock"))
            .unwrap();
        lock_b.try_lock().unwrap();
        let token_b = root_b.join("ipc-token");
        std::fs::write(&token_b, "tok-b").unwrap();
        let desc_b = descriptor::EngineDescriptor {
            pid: 4001,
            port: port_b,
            build_id: None,
            org_id: Some("org_b".into()),
            user_id: Some("user_1".into()),
            scope: "synced".into(),
            ipc_token_file: token_b,
            started_at_ms: 1_700_000_000_000,
        };
        std::fs::write(descriptor::descriptor_path(&root_b), serde_json::to_string(&desc_b).unwrap()).unwrap();

        let config = Config::test_config(stale_port, &data_dir);
        let engine = Rc::new(Engine::test_engine(config));
        let connected = Rc::new(Cell::new(0usize));
        let seen = connected.clone();
        engine.on_connect(move |_| seen.set(seen.get() + 1));

        let mut sup = std::pin::pin!(engine.clone().supervise());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(matches!(sup.as_mut().poll(&mut cx), Poll::Pending));
        accepted_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("supervise must begin dialing stale_port");

        // While supervise() is suspended inside rpc::connect(stale_port).await,
        // switch to org_b (bumps target_gen and attaches org_b's RPC).
        run(engine.switch_org("org_b", "user_1")).expect("switch to org_b");
        let org_b_rpc = engine.current().expect("org_b rpc attached");
        assert_eq!(connected.get(), 1);
        assert_eq!(engine.active_org().as_deref(), Some("org_b"));

        // Now allow the stale connect to resolve Ok(rpc) and poll supervise().
        let _ = release_tx.send(());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stale_closed.load(Ordering::Acquire) && Instant::now() < deadline {
            let _ = sup.as_mut().poll(&mut cx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(stale_closed.load(Ordering::Acquire), "stale rpc must be closed, never attached");
        assert_eq!(connected.get(), 1, "stale rpc must not fire on_connect");
        assert!(engine.current().is_some_and(|r| r.same(&org_b_rpc)), "org_b rpc must remain active");
        assert!(!org_b_rpc.is_closed(), "org_b rpc must stay open");
        assert_eq!(engine.active_org().as_deref(), Some("org_b"));
    }

    #[test]
    fn supervise_discards_stale_error_without_backoff_or_unreachable() {
        use std::sync::{Arc, atomic::AtomicBool, mpsc};

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(data_dir.join("ipc-token"), "tok-local").unwrap();

        // Gated server on port_a that returns HTTP 401 (DialError::Unauthorized) once released.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port_a = listener.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else { return };
            let _ = accepted_tx.send(());
            let _ = release_rx.recv();
            let _ = tungstenite::accept_hdr(stream, |_: &tungstenite::handshake::server::Request, _| {
                Err(tungstenite::http::Response::builder().status(401).body(None).unwrap())
            });
        });

        // New target org_b ready to accept immediately once target changes.
        let stop_b = Arc::new(AtomicBool::new(false));
        let port_b = mock_ws_daemon("tok-b".into(), stop_b);
        let root_b = descriptor::synced_profile_root(&data_dir, "org_b", "user_1");
        std::fs::create_dir_all(&root_b).unwrap();
        let lock_b = std::fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .open(root_b.join("engine.lock"))
            .unwrap();
        lock_b.try_lock().unwrap();
        let token_b = root_b.join("ipc-token");
        std::fs::write(&token_b, "tok-b").unwrap();
        let desc_b = descriptor::EngineDescriptor {
            pid: 4002,
            port: port_b,
            build_id: None,
            org_id: Some("org_b".into()),
            user_id: Some("user_1".into()),
            scope: "synced".into(),
            ipc_token_file: token_b.clone(),
            started_at_ms: 1_700_000_000_000,
        };
        std::fs::write(descriptor::descriptor_path(&root_b), serde_json::to_string(&desc_b).unwrap()).unwrap();

        let config = Config::test_config(port_a, &data_dir);
        let engine = Rc::new(Engine::test_engine(config));
        // Force unreachable() to be true if checked so we catch any stale error reaching it.
        engine.down_since.set(Instant::now() - CONNECT_WAIT - Duration::from_secs(1));
        let unreachable_fired = Rc::new(Cell::new(false));
        let uf = unreachable_fired.clone();
        engine.on_unreachable(move || uf.set(true));

        let mut sup = std::pin::pin!(engine.clone().supervise());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(matches!(sup.as_mut().poll(&mut cx), Poll::Pending));
        accepted_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("supervise must dial port_a");

        // Retarget to org_b and advance target_gen BEFORE port_a fails with 401.
        *engine.target.borrow_mut() = Some(OrgTarget {
            org_id: "org_b".into(),
            user_id: "user_1".into(),
            profile_root: root_b,
            port: port_b,
            token_file: token_b,
        });
        engine.target_gen.set(engine.target_gen.get().wrapping_add(1));

        let _ = release_tx.send(());
        let deadline = Instant::now() + Duration::from_secs(2);
        while engine.current().is_none() && Instant::now() < deadline {
            let _ = sup.as_mut().poll(&mut cx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.current().is_some(), "supervise must immediately reconnect to new target after stale error");
        assert!(!unreachable_fired.get(), "stale target error must not trigger unreachable listeners");
    }

    #[test]
    fn two_phase_local_switch_defers_attach_until_commit_and_clears_org_state() {
        use std::fs::File;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let stop_local = Arc::new(AtomicBool::new(false));
        let stop_org = Arc::new(AtomicBool::new(false));
        let port_local = mock_ws_daemon("tok-local".into(), stop_local);
        let port_org = mock_ws_daemon("tok-org".into(), stop_org);

        std::fs::write(data_dir.join("ipc-token"), "tok-local").unwrap();

        let root_org = descriptor::synced_profile_root(&data_dir, "org_a", "user_1");
        std::fs::create_dir_all(&root_org).unwrap();
        let lock_org = File::options().create(true).read(true).write(true).open(root_org.join("engine.lock")).unwrap();
        lock_org.try_lock().unwrap();
        let token_org = root_org.join("ipc-token");
        std::fs::write(&token_org, "tok-org").unwrap();
        let desc_org = descriptor::EngineDescriptor {
            pid: 5001,
            port: port_org,
            build_id: None,
            org_id: Some("org_a".into()),
            user_id: Some("user_1".into()),
            scope: "synced".into(),
            ipc_token_file: token_org,
            started_at_ms: 1_700_000_000_000,
        };
        std::fs::write(descriptor::descriptor_path(&root_org), serde_json::to_string(&desc_org).unwrap()).unwrap();

        let config = Config::test_config(port_local, &data_dir);
        let engine = Rc::new(Engine::test_engine(config));
        engine.signed_in.set(true);

        let connected = Rc::new(Cell::new(0usize));
        let observed_at_connect = Rc::new(RefCell::new(Vec::<(Option<String>, bool)>::new()));
        let seen = connected.clone();
        let obs = observed_at_connect.clone();
        let eng_ref = engine.clone();
        engine.on_connect(move |_| {
            seen.set(seen.get() + 1);
            obs.borrow_mut().push((eng_ref.active_org(), eng_ref.signed_in.get()));
        });

        run(engine.switch_org("org_a", "user_1")).expect("switch to org_a");
        assert_eq!(connected.get(), 1);
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));
        let org_rpc = engine.current().expect("org rpc");

        // Phase 1: prepare_local_switch connects to local without mutating target,
        // observed_org, signed_in, or firing on_connect.
        let prepared_dropped = run(engine.prepare_local_switch()).expect("prepare local");
        assert_eq!(connected.get(), 1, "prepare must not fire on_connect");
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));
        assert!(engine.has_target());
        assert!(engine.signed_in.get());
        assert!(engine.current().is_some_and(|r| r.same(&org_rpc)));

        // Dropping an uncommitted PreparedLocalSwitch closes its candidate RPC cleanly.
        drop(prepared_dropped);
        assert!(!org_rpc.is_closed());
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));

        // Concurrent target_gen bump invalidates a prepared local switch on commit.
        let stale_prepared = run(engine.prepare_local_switch()).expect("prepare local");
        engine.target_gen.set(engine.target_gen.get().wrapping_add(1));
        assert_eq!(engine.commit_local_switch(stale_prepared), Err("cancelled".into()));
        assert_eq!(connected.get(), 1);
        assert_eq!(engine.active_org().as_deref(), Some("org_a"));

        // Phase 2: committing a valid PreparedLocalSwitch atomically clears org state &
        // signed_in BEFORE firing on_connect listeners.
        let prepared = run(engine.prepare_local_switch()).expect("prepare local");
        engine.commit_local_switch(prepared).expect("commit local");
        assert_eq!(connected.get(), 2);
        assert!(engine.active_org().is_none());
        assert!(!engine.has_target());
        assert!(!engine.signed_in.get());
        assert_eq!(observed_at_connect.borrow().last(), Some(&(None, false)));
    }
}
