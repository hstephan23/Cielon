use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use cielon_microvm_host::error::HostResult;
use cielon_microvm_host::os::{
    ProcessExit, ProcessSignal, ProcessTable, SpawnSpec, SpawnedProcess,
};
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::{body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::UnixListener;
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

struct Child {
    id: String,
    identity: String,
    listener: JoinHandle<()>,
    exit: oneshot::Sender<ProcessExit>,
}

#[derive(Default)]
pub struct Api {
    pub calls: Vec<(String, Value)>,
    pub fail: Option<&'static str>,
    pub hang: Option<&'static str>,
    pub mmds: HashMap<u32, Value>,
}

impl Api {
    fn respond(&mut self, pid: u32, jail: Option<&Path>, route: &str, body: Value) -> Option<u16> {
        self.calls.push((route.to_string(), body.clone()));
        if self.hang == Some(route) {
            return None;
        }
        if self.fail == Some(route) {
            return Some(500);
        }
        let resolve = |v: &Value| {
            let path = v.as_str().unwrap();
            match jail {
                Some(root) => root.join(path.strip_prefix('/').unwrap()),
                None => PathBuf::from(path),
            }
        };
        match route {
            "PUT /machine-config" => assert!(body["vcpu_count"].is_number()),
            "PUT /boot-source" => assert!(resolve(&body["kernel_image_path"]).is_file()),
            "PUT /drives/rootfs" => {
                let path = resolve(&body["path_on_host"]);
                assert!(path.starts_with("/dev/vg") || path.is_file());
            }
            "PUT /network-interfaces/eth0" => {
                assert!(body["host_dev_name"].as_str().unwrap().starts_with("fc"))
            }
            "PUT /mmds/config" => assert_eq!(body["version"], "V2"),
            "PUT /mmds" => {
                self.mmds.insert(pid, body);
            }
            "PUT /actions" => assert!(matches!(
                body["action_type"].as_str(),
                Some("InstanceStart" | "SendCtrlAltDel")
            )),
            "PATCH /vm" => assert_eq!(body["state"], "Paused"),
            "PUT /snapshot/create" => {
                assert_eq!(body["snapshot_type"], "Full");
                std::fs::write(resolve(&body["snapshot_path"]), b"vmstate").unwrap();
                std::fs::write(resolve(&body["mem_file_path"]), b"memory").unwrap();
            }
            "PUT /snapshot/load" => {
                assert_eq!(body["resume_vm"], true);
                assert_eq!(
                    std::fs::read(resolve(&body["snapshot_path"])).unwrap(),
                    b"vmstate"
                );
                assert_eq!(
                    std::fs::read(resolve(&body["mem_backend"]["backend_path"])).unwrap(),
                    b"memory"
                );
            }
            _ => panic!("unknown API route {route}"),
        }
        Some(204)
    }
}

#[derive(Default)]
pub struct FakeFirecrackerProcess {
    pub api: Arc<Mutex<Api>>,
    pub spawns: Mutex<Vec<SpawnSpec>>,
    pub signals: Mutex<Vec<(u32, ProcessSignal)>>,
    children: Mutex<HashMap<u32, Child>>,
    pub recycle_on_term: Mutex<bool>,
    pub ignore_term: Mutex<bool>,
}

impl FakeFirecrackerProcess {
    pub fn exit(&self, pid: u32, code: i32) {
        let child = self.children.lock().unwrap().remove(&pid).unwrap();
        child.listener.abort();
        let _ = child.exit.send(ProcessExit {
            code: Some(code),
            signal: None,
        });
    }

    pub fn recycle(&self, pid: u32) {
        self.children
            .lock()
            .unwrap()
            .get_mut(&pid)
            .unwrap()
            .identity = "new generation".into();
    }

    pub fn count(&self) -> usize {
        self.children.lock().unwrap().len()
    }
}

impl Drop for FakeFirecrackerProcess {
    fn drop(&mut self) {
        for child in self.children.get_mut().unwrap().values() {
            child.listener.abort();
        }
    }
}

#[async_trait]
impl ProcessTable for FakeFirecrackerProcess {
    async fn spawn(&self, spec: SpawnSpec) -> HostResult<SpawnedProcess> {
        let listener = UnixListener::bind(&spec.socket_path).unwrap();
        let jail = spec
            .args
            .contains(&"--chroot-base-dir".to_owned())
            .then(|| {
                spec.socket_path
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .to_owned()
            });
        let id = spec.sandbox_id.clone();
        let mut spawns = self.spawns.lock().unwrap();
        spawns.push(spec);
        let pid = 1000 + spawns.len() as u32;
        let identity = format!("generation-{pid}");
        let api = self.api.clone();
        let (exit, exit_rx) = oneshot::channel();
        let listener = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                while connections.try_join_next().is_some() {}
                let api = api.clone();
                let jail = jail.clone();
                connections.spawn(async move {
                    let service = service_fn(move |req: Request<Incoming>| {
                        let api = api.clone();
                        let jail = jail.clone();
                        async move {
                            assert_eq!(req.version(), http::Version::HTTP_11);
                            let route = format!("{} {}", req.method(), req.uri());
                            let data = req.into_body().collect().await.unwrap().to_bytes();
                            let body = serde_json::from_slice(&data).unwrap();
                            let status =
                                api.lock()
                                    .unwrap()
                                    .respond(pid, jail.as_deref(), &route, body);
                            let Some(status) = status else {
                                return std::future::pending().await;
                            };
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(status)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            )
                        }
                    });
                    // The socket readiness probe connects without sending a request.
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        self.children.lock().unwrap().insert(
            pid,
            Child {
                id,
                identity: identity.clone(),
                listener,
                exit,
            },
        );
        Ok(SpawnedProcess {
            pid,
            identity: Some(identity),
            exit_rx,
        })
    }

    async fn is_alive(&self, pid: u32) -> bool {
        self.children.lock().unwrap().contains_key(&pid)
    }

    async fn is_same_process(&self, pid: u32, id: &str, identity: Option<&str>) -> bool {
        self.children
            .lock()
            .unwrap()
            .get(&pid)
            .is_some_and(|c| c.id == id && identity == Some(c.identity.as_str()))
    }

    async fn signal(&self, pid: u32, sig: ProcessSignal) -> HostResult<()> {
        self.signals.lock().unwrap().push((pid, sig));
        if sig == ProcessSignal::Term {
            if *self.recycle_on_term.lock().unwrap() {
                self.recycle(pid);
                return Ok(());
            }
            if *self.ignore_term.lock().unwrap() {
                return Ok(());
            }
        }
        self.exit(pid, 137);
        Ok(())
    }
}
